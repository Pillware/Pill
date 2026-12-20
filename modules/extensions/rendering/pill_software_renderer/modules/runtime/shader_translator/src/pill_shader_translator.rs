//! What a shader does, read from its WGSL: the resources it binds and how
//! often each of its expressions runs.
//!
//! # Responsibilities
//!
//! - Parse a shader's vertex and fragment stages with naga and reject one that
//!   does not validate.
//! - Report the bindings each stage declares: the group, the binding and the
//!   kind of resource.
//! - Report how often every expression runs: once per translation, per draw,
//!   per instance, per vertex or per pixel.
//!
//! # Design
//!
//! The translator writes Rust from what this crate reports. The development
//! host's interpreter parses the same WGSL with naga itself, so the two
//! execution paths share the parser but not this analysis. The frequency is
//! computed here, once, from what each expression reads.
//!
//! An expression's frequency is the highest one among the values it reads. A
//! literal is constant. A uniform buffer belongs to the draw. The instance
//! buffer carries the model matrix rows, so a vertex attribute it carries
//! belongs to the instance, and every other attribute to the vertex. A varying
//! (a value the vertex stage writes and the fragment stage reads) arrives
//! interpolated, so it belongs to the pixel, and so does anything computed from
//! it. A value that needs a pixel cannot be computed once per vertex.
//!
//! naga's IR is internal to the GPU stack and changes with it. Only the
//! host-side tools that read a shader use it: this crate and the development
//! host's interpreter. No device build links either of them.

// Module tree
/// The project scan: what a project's files ask of one target.
pub mod check;

// External crates
use naga::valid::{Capabilities, ValidationFlags, Validator};

// =============================================================================
// Level
// =============================================================================

/// How often an expression runs.
///
/// The variants are declared from the least to the most frequent work, so the
/// derived ordering is also the rule for joining two dependencies: the most
/// frequent one wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// A literal or a constant expression: computed at translation time.
    Constant,
    /// Depends on a uniform the draw sets.
    PerDraw,
    /// Depends on an attribute only the instance buffer carries.
    PerInstance,
    /// Depends on a vertex attribute.
    PerVertex,
    /// Depends on a varying, which the fragment stage interpolates per pixel.
    PerPixel,
}

impl Level {
    /// The level this name means, or `None` when it is not one.
    pub fn from_name(name: &str) -> Option<Level> {
        [
            Level::Constant,
            Level::PerDraw,
            Level::PerInstance,
            Level::PerVertex,
            Level::PerPixel,
        ]
        .into_iter()
        .find(|level| level.name() == name)
    }

    /// The name of this level: `constant`, `per_draw` and so on.
    pub fn name(self) -> &'static str {
        match self {
            Level::Constant => "constant",
            Level::PerDraw => "per_draw",
            Level::PerInstance => "per_instance",
            Level::PerVertex => "per_vertex",
            Level::PerPixel => "per_pixel",
        }
    }
}

// =============================================================================
// Bindings
// =============================================================================

/// The kind of resource a binding holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    /// A uniform buffer.
    Uniform,
    /// A storage buffer.
    Storage,
    /// A sampled texture.
    Texture,
    /// A sampler.
    Sampler,
}

/// One resource a stage binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// `vertex` or `fragment`.
    pub stage: String,
    /// The bind group the resource sits in.
    pub group: u32,
    /// The binding inside that group.
    pub binding: u32,
    /// What the binding holds.
    pub kind: BindingKind,
    /// The name the source gives it, when it has one.
    pub name: String,
}

// =============================================================================
// Program
// =============================================================================

/// One struct a shader declares, as Rust would hold it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    /// The struct's name in the source.
    pub name: String,
    /// Its members, in declaration order, as (name, Rust type) pairs.
    pub members: Vec<(String, String)>,
}

/// One shader's contents, read from its WGSL.
#[derive(Clone, Debug, Default)]
pub struct Program {
    /// Every binding the two stages declare, in source order.
    pub bindings: Vec<Binding>,
    /// The structs the shader declares, in source order, each with the Rust
    /// types its members become.
    pub structs: Vec<StructLayout>,
    /// The frequency of every expression of the vertex stage, by index.
    pub vertex_levels: Vec<Level>,
    /// The frequency of every expression of the fragment stage, by index.
    pub fragment_levels: Vec<Level>,
}

impl Program {
    /// Parses and validates a shader's two stages.
    ///
    /// # Errors
    ///
    /// Returns the parser's error, which names the line that is wrong, or the
    /// validator's error. When a stage has no entry point, the message is the
    /// stage's name and `no entry point`.
    pub fn parse(vertex_wgsl: &str, fragment_wgsl: &str) -> Result<Program, String> {
        let vertex = parse_stage(vertex_wgsl, "vertex")?;
        let fragment = parse_stage(fragment_wgsl, "fragment")?;
        let mut program = Program::default();
        program.bindings.extend(vertex.bindings);
        program.bindings.extend(fragment.bindings);
        program.structs = struct_layouts(&vertex.module);
        for layout in struct_layouts(&fragment.module) {
            let already_declared = program
                .structs
                .iter()
                .any(|existing_layout| existing_layout.name == layout.name);
            if !already_declared {
                program.structs.push(layout);
            }
        }
        program.vertex_levels = vertex.levels;
        program.fragment_levels = fragment.levels;
        Ok(program)
    }

    /// Counts the fragment stage's expressions that run at `level` or more
    /// often.
    pub fn fragment_expressions_at_least(&self, level: Level) -> usize {
        self.fragment_levels
            .iter()
            .filter(|expression_level| **expression_level >= level)
            .count()
    }
}

// =============================================================================
// Parsing one stage
// =============================================================================

/// One stage's bindings, levels and the module they were read from.
struct Stage {
    bindings: Vec<Binding>,
    levels: Vec<Level>,
    module: naga::Module,
}

/// Which vertex-input `@location`s the instance buffer carries.
///
/// The engine's instance layout puts the model matrix rows at locations 1 to
/// 3 and the vertex's own data at every other location. An expression that
/// reads one of these runs once per instance instead of once per vertex.
const INSTANCE_LOCATIONS: [u32; 3] = [1, 2, 3];

/// Parses and validates one stage and walks its entry point.
fn parse_stage(source: &str, stage_name: &str) -> Result<Stage, String> {
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|error| format!("{stage_name} shader: {}", error.emit_to_string(source)))?;
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|error| format!("{stage_name} shader: {error}"))?;
    let entry = module
        .entry_points
        .first()
        .ok_or_else(|| format!("{stage_name} shader: no entry point"))?;
    let bindings = collect_bindings(&module, stage_name);
    let levels = expression_levels(&module, entry);
    Ok(Stage {
        bindings,
        levels,
        module,
    })
}

/// What each of a module's structs becomes in Rust.
///
/// A matrix arrives in std140 layout (the rules WGSL uses to pack values in a
/// buffer) as an array of four `vec4`s. It becomes a `Mat4`, because that is
/// what the shader's arithmetic means and what the runtime library multiplies.
/// A struct member that is itself a struct keeps its name.
fn struct_layouts(module: &naga::Module) -> Vec<StructLayout> {
    let mut layouts = Vec::new();
    for (_, ty) in module.types.iter() {
        let naga::TypeInner::Struct { members, .. } = &ty.inner else {
            continue;
        };
        let Some(name) = &ty.name else {
            continue;
        };
        // A std140 matrix's wrapper struct is a matrix, not a layout of its own.
        if let [member] = members.as_slice() {
            if is_matrix_wrapper_member(member.name.as_deref())
                && rust_type(module, member.ty).as_deref() == Some("Mat4")
            {
                continue;
            }
        }
        let mut mapped_members = Vec::new();
        let mut all_members_mapped = true;
        for member in members {
            let Some(member_name) = &member.name else {
                all_members_mapped = false;
                break;
            };
            match rust_type(module, member.ty) {
                Some(rust_type_name) => mapped_members.push((member_name.clone(), rust_type_name)),
                None => {
                    all_members_mapped = false;
                    break;
                }
            }
        }
        if all_members_mapped {
            layouts.push(StructLayout {
                name: name.clone(),
                members: mapped_members,
            });
        }
    }
    layouts
}

/// The Rust type a WGSL type becomes, or `None` for one the emitter has not
/// covered yet.
fn rust_type(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Option<String> {
    match &module.types[ty].inner {
        naga::TypeInner::Scalar(scalar) => scalar_type_name(*scalar).map(str::to_string),
        naga::TypeInner::Vector { size, scalar } => {
            let scalar_type = scalar_type_name(*scalar)?;
            let vector_type = match size {
                naga::VectorSize::Bi => "Vec2",
                naga::VectorSize::Tri => "Vec3",
                naga::VectorSize::Quad => "Vec4",
            };
            // The runtime's vectors hold floats; a vector of integers is a short
            // array of them, which is what the shader's arithmetic on it becomes.
            if scalar_type == "f32" {
                Some(vector_type.to_string())
            } else {
                Some(format!("[{scalar_type}; {}]", component_count(*size)))
            }
        }
        naga::TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } => {
            let scalar_type = scalar_type_name(*scalar)?;
            let matrix_type = match (columns, rows) {
                (naga::VectorSize::Quad, naga::VectorSize::Quad) => "Mat4",
                (naga::VectorSize::Tri, naga::VectorSize::Tri) => "Mat3",
                _ => return None,
            };
            (scalar_type == "f32").then(|| matrix_type.to_string())
        }
        naga::TypeInner::Array {
            base,
            size: naga::ArraySize::Constant(count),
            ..
        } => {
            // Four `vec4`s in one array is how std140 stores a matrix.
            if let naga::TypeInner::Vector {
                size: naga::VectorSize::Quad,
                scalar,
            } = &module.types[*base].inner
            {
                if count.get() == 4 && scalar_type_name(*scalar) == Some("f32") {
                    return Some("Mat4".to_string());
                }
            }
            // Any other array - a light list, say - is an array of what it holds.
            let element = rust_type(module, *base)?;
            Some(format!("[{element}; {}]", count.get()))
        }
        naga::TypeInner::Struct { members, .. } => {
            // A std140 matrix arrives as a struct holding one array of four
            // `vec4`s; it means a matrix, so it becomes one.
            if let [member] = members.as_slice() {
                if is_matrix_wrapper_member(member.name.as_deref())
                    && rust_type(module, member.ty).as_deref() == Some("Mat4")
                {
                    return Some("Mat4".to_string());
                }
            }
            module.types[ty].name.clone()
        }
        _ => None,
    }
}

/// The Rust name of a scalar type, or `None` for one the runtime lacks.
fn scalar_type_name(scalar: naga::Scalar) -> Option<&'static str> {
    match scalar {
        naga::Scalar {
            kind: naga::ScalarKind::Float,
            width: 4,
        } => Some("f32"),
        naga::Scalar {
            kind: naga::ScalarKind::Uint,
            width: 4,
        } => Some("u32"),
        naga::Scalar {
            kind: naga::ScalarKind::Sint,
            width: 4,
        } => Some("i32"),
        _ => None,
    }
}

/// Every global variable that carries a binding, in declaration order.
fn collect_bindings(module: &naga::Module, stage_name: &str) -> Vec<Binding> {
    module
        .global_variables
        .iter()
        .filter_map(|(_, variable)| {
            let binding = variable.binding.as_ref()?;
            let kind = match variable.space {
                naga::AddressSpace::Uniform => BindingKind::Uniform,
                naga::AddressSpace::Storage { .. } => BindingKind::Storage,
                naga::AddressSpace::Handle => match module.types[variable.ty].inner {
                    naga::TypeInner::Image { .. } => BindingKind::Texture,
                    naga::TypeInner::Sampler { .. } => BindingKind::Sampler,
                    _ => return None,
                },
                _ => return None,
            };
            Some(Binding {
                stage: stage_name.to_string(),
                group: binding.group,
                binding: binding.binding,
                kind,
                name: variable.name.clone().unwrap_or_default(),
            })
        })
        .collect()
}

/// The level of every expression of the entry point, by index.
fn expression_levels(module: &naga::Module, entry: &naga::EntryPoint) -> Vec<Level> {
    let function = &entry.function;
    let mut levels: Vec<Level> = vec![Level::Constant; function.expressions.len()];
    // Step 1: give each entry argument its level. A vertex entry takes the
    // vertex input struct, and the instance buffer feeds some of its members. A
    // fragment entry takes interpolated varyings, which are per pixel.
    let argument_levels = argument_levels(module, entry);
    let members = vertex_member_levels(module, entry);
    // Step 2: walk the expressions in order. naga adds an expression only after
    // the expressions it reads, so one pass finds every level.
    for (handle, expression) in function.expressions.iter() {
        if let naga::Expression::AccessIndex { base, index } = expression {
            if matches!(
                function.expressions[*base],
                naga::Expression::FunctionArgument(0)
            ) && !members.is_empty()
            {
                levels[handle.index()] = members
                    .get(*index as usize)
                    .copied()
                    .unwrap_or(Level::PerVertex);
                continue;
            }
        }
        levels[handle.index()] = level_of(module, expression, &levels, &argument_levels);
    }
    levels
}

/// The level of each member of the vertex input struct.
///
/// The engine's instance layout gives the model matrix rows locations of their
/// own. A member bound to one of those runs once per instance; every other
/// member runs once per vertex. A fragment entry has no such struct, so its
/// list is empty.
fn vertex_member_levels(module: &naga::Module, entry: &naga::EntryPoint) -> Vec<Level> {
    if entry.stage != naga::ShaderStage::Vertex {
        return Vec::new();
    }
    let Some(argument) = entry.function.arguments.first() else {
        return Vec::new();
    };
    let naga::TypeInner::Struct { members, .. } = &module.types[argument.ty].inner else {
        return Vec::new();
    };
    members
        .iter()
        .map(|member| match &member.binding {
            Some(naga::Binding::Location { location, .. })
                if INSTANCE_LOCATIONS.contains(location) =>
            {
                Level::PerInstance
            }
            _ => Level::PerVertex,
        })
        .collect()
}

/// The level of each of the entry point's arguments.
///
/// A fragment entry takes the varyings the previous stage wrote. The rasterizer
/// interpolates them per pixel, so all of them are per pixel. A vertex entry
/// takes the vertex input struct, which mixes per-vertex attributes with the
/// instance buffer's rows. The struct as a whole counts as per vertex, and a
/// row gets its own level when an expression reads one.
fn argument_levels(_module: &naga::Module, entry: &naga::EntryPoint) -> Vec<Level> {
    let function = &entry.function;
    function
        .arguments
        .iter()
        .map(|_| match entry.stage {
            naga::ShaderStage::Vertex => Level::PerVertex,
            _ => Level::PerPixel,
        })
        .collect()
}

/// The level of one expression, from the levels of what it reads.
fn level_of(
    _module: &naga::Module,
    expression: &naga::Expression,
    levels: &[Level],
    arguments: &[Level],
) -> Level {
    use naga::Expression as E;
    let of = |handle: &naga::Handle<naga::Expression>| levels[handle.index()];
    let join = |left: Level, right: Level| left.max(right);
    match expression {
        E::Literal(_) | E::Constant(_) | E::ZeroValue(_) => Level::Constant,
        E::FunctionArgument(index) => arguments
            .get(*index as usize)
            .copied()
            .unwrap_or(Level::PerVertex),
        E::GlobalVariable(_) => Level::PerDraw,
        E::Override(_) => Level::Constant,
        E::LocalVariable(_) => Level::Constant,
        E::Load { pointer } => of(pointer),
        E::Access { base, index } => join(of(base), of(index)),
        E::AccessIndex { base, .. } => of(base),
        E::Splat { value, .. } => of(value),
        E::Swizzle { vector, .. } => of(vector),
        E::Compose { components, .. } => components.iter().map(of).fold(Level::Constant, join),
        E::Unary { expr, .. } => of(expr),
        E::Binary { left, right, .. } => join(of(left), of(right)),
        E::Select {
            condition,
            accept,
            reject,
        } => join(join(of(condition), of(accept)), of(reject)),
        E::Relational { argument, .. } => of(argument),
        E::Math {
            arg,
            arg1,
            arg2,
            arg3,
            ..
        } => [Some(*arg), *arg1, *arg2, *arg3]
            .into_iter()
            .flatten()
            .map(|handle| of(&handle))
            .fold(Level::Constant, join),
        E::As { expr, .. } => of(expr),
        E::ArrayLength(handle) => of(handle),
        // Everything else - a call, a texture sample, a derivative - depends on
        // data that a helper function or the fragment stage reads. It is
        // counted as per pixel, the most frequent level, until the walk handles
        // it.
        _ => Level::PerPixel,
    }
}

// =============================================================================
// Emitting
// =============================================================================

/// The `ShaderInfo` constant: what the shader is called and the bindings it
/// expects.
fn shader_info_lines(
    shader_name: &str,
    program: &Program,
    reads_fragment_position: bool,
) -> Vec<String> {
    let mut lines = vec![
        format!("/// What the {shader_name} shader is."),
        "pub const SHADER_INFO: ShaderInfo = ShaderInfo {".to_string(),
        format!("    name: \"{shader_name}\","),
        "    vertex: \"vertex\",".to_string(),
        "    fragment: \"fragment\",".to_string(),
        "    bindings: &[".to_string(),
    ];
    for binding in &program.bindings {
        lines.push("        ShaderBinding {".to_string());
        lines.push(format!("            stage: \"{}\",", binding.stage));
        lines.push(format!("            group: {},", binding.group));
        lines.push(format!("            binding: {},", binding.binding));
        lines.push(format!(
            "            kind: BindingKind::{:?},",
            binding.kind
        ));
        lines.push(format!("            name: \"{}\",", binding.name));
        lines.push("        },".to_string());
    }
    lines.push("    ],".to_string());
    lines.push(format!(
        "    reads_fragment_position: {reads_fragment_position},"
    ));
    lines.push("};".to_string());
    lines
}

/// The lines that declare one struct.
fn struct_lines(layout: &StructLayout) -> Vec<String> {
    let mut lines = vec![
        format!("/// The `{}` struct.", layout.name),
        "#[repr(C)]".to_string(),
        "#[allow(non_camel_case_types, non_snake_case)]".to_string(),
        "#[derive(Clone, Copy, Debug, Default, PartialEq)]".to_string(),
        format!("pub struct {} {{", layout.name),
    ];
    for (member, rust_type_name) in &layout.members {
        lines.push(format!("    /// The `{member}` member."));
        lines.push(format!("    pub {member}: {rust_type_name},"));
    }
    lines.push("}".to_string());
    lines
}

// =============================================================================
// Emitting the functions
// =============================================================================

/// Writes one shader as a single Rust module: the structs it declares, then
/// the functions of its vertex stage and its fragment stage, then the
/// `ShaderInfo` that names the two entry points.
///
/// `shader_name` is the name the module carries, in its header line and in the
/// `ShaderInfo` constant.
///
/// # Errors
///
/// Returns the name of the first construct the walk does not handle. A shader
/// that outgrows the walk fails here instead of producing code that draws the
/// wrong picture.
pub fn emit_shader_module(
    shader_name: &str,
    vertex_wgsl: &str,
    fragment_wgsl: &str,
) -> Result<String, String> {
    let program = Program::parse(vertex_wgsl, fragment_wgsl)?;
    let vertex = stage_functions(vertex_wgsl, "vertex", "vertex")?;
    let fragment = stage_functions(fragment_wgsl, "fragment", "fragment")?;
    let mut imports = vec![
        "BindingKind".to_string(),
        "ShaderBinding".to_string(),
        "ShaderInfo".to_string(),
    ];
    for layout in &program.structs {
        for (_, rust_type_name) in &layout.members {
            if is_runtime_type(rust_type_name) && !imports.contains(rust_type_name) {
                imports.push(rust_type_name.clone());
            }
        }
    }
    for import in vertex.0.into_iter().chain(fragment.0) {
        if !imports.contains(&import) {
            imports.push(import);
        }
    }
    imports.sort_unstable();
    let mut lines = vec![
        format!("// The {shader_name} shader, generated from its two stages."),
        "//".to_string(),
        "// Written by pill_shader_translator: regenerate it, never edit it.".to_string(),
        String::new(),
        "// External crates".to_string(),
        format!("use pill_shader_runtime::{{{}}};", imports.join(", ")),
    ];
    for layout in &program.structs {
        lines.push(String::new());
        lines.extend(struct_lines(layout));
    }
    for text in vertex.1.into_iter().chain(fragment.1) {
        lines.push(String::new());
        lines.push(text);
    }
    lines.push(String::new());
    lines.extend(shader_info_lines(shader_name, &program, fragment.2));
    Ok(lines.join("\n") + "\n")
}

/// Writes one stage of a shader as a Rust module of its own: the structs it
/// declares, then the helper functions and the entry point that compute with
/// them.
///
/// `entry_name` is the name the entry point gets in the generated code.
///
/// # Errors
///
/// Returns the name of the first construct the walk does not handle.
pub fn emit_stage_module(
    source: &str,
    stage_name: &str,
    entry_name: &str,
) -> Result<String, String> {
    let stage = parse_stage(source, stage_name)?;
    let (imports, functions, _) = stage_functions(source, stage_name, entry_name)?;
    let mut lines = vec![
        format!("// The {stage_name} stage, generated from its WGSL."),
        "//".to_string(),
        "// Written by pill_shader_translator: regenerate it, never edit it.".to_string(),
        String::new(),
        "// External crates".to_string(),
        format!("use pill_shader_runtime::{{{}}};", imports.join(", ")),
    ];
    for layout in struct_layouts(&stage.module) {
        lines.push(String::new());
        lines.extend(struct_lines(&layout));
    }
    for text in functions {
        lines.push(String::new());
        lines.push(text);
    }
    Ok(lines.join("\n") + "\n")
}

/// The imports one stage needs and the text of its functions, helpers first.
fn stage_functions(
    source: &str,
    stage_name: &str,
    entry_name: &str,
) -> Result<(Vec<String>, Vec<String>, bool), String> {
    let stage = parse_stage(source, stage_name)?;
    let entry = stage
        .module
        .entry_points
        .first()
        .ok_or_else(|| format!("{stage_name} shader: no entry point"))?;
    let mut imports = Vec::new();
    let mut functions = Vec::new();
    let helpers: Vec<(String, naga::Handle<naga::Function>)> = stage
        .module
        .functions
        .iter()
        .map(|(handle, function)| {
            (
                function
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("helper_{}", handle.index())),
                handle,
            )
        })
        .collect();
    for (name, handle) in helpers {
        let (text, _) = emit_function(
            &stage.module,
            stage_name,
            &mut imports,
            &stage.module.functions[handle],
            &name,
            false,
        )?;
        functions.push(text);
    }
    let (text, reads_builtin) = emit_function(
        &stage.module,
        stage_name,
        &mut imports,
        &entry.function,
        entry_name,
        true,
    )?;
    functions.push(text);
    // The struct members are held in the runtime's own types, which the file
    // has to import as well as the functions it calls.
    for layout in struct_layouts(&stage.module) {
        for (_, rust_type_name) in &layout.members {
            if is_runtime_type(rust_type_name) && !imports.contains(rust_type_name) {
                imports.push(rust_type_name.clone());
            }
        }
    }
    imports.sort_unstable();
    Ok((imports, functions, reads_builtin))
}

/// Every global a function reads, in the order it declares them.
fn used_globals(
    module: &naga::Module,
    function: &naga::Function,
) -> Vec<naga::Handle<naga::GlobalVariable>> {
    let mut globals = Vec::new();
    for (_, expression) in function.expressions.iter() {
        if let naga::Expression::GlobalVariable(handle) = expression {
            if !globals.contains(handle) {
                globals.push(*handle);
            }
        }
    }
    globals.sort_by_key(|handle| handle.index());
    globals.retain(|handle| {
        !matches!(
            module.types[module.global_variables[*handle].ty].inner,
            naga::TypeInner::Sampler { .. }
        )
    });
    globals
}

/// One function as Rust: its signature and its body.
fn emit_function(
    module: &naga::Module,
    stage: &str,
    imports: &mut Vec<String>,
    function: &naga::Function,
    function_name: &str,
    is_entry: bool,
) -> Result<(String, bool), String> {
    let mut walk = Walk::new(module, stage, imports, function);
    let mut parameters = Vec::new();
    for (index, argument) in function.arguments.iter().enumerate() {
        let argument_name = match &argument.name {
            Some(wgsl) => to_rust_name(wgsl),
            None => format!("argument_{index}"),
        };
        let argument_type = match &module.types[argument.ty].inner {
            naga::TypeInner::Struct { .. } => {
                let Some(struct_name) = &module.types[argument.ty].name else {
                    return Err(format!("{stage} shader: an unnamed struct argument"));
                };
                format!("&{}", struct_name.clone())
            }
            _ => rust_type(module, argument.ty).ok_or_else(|| {
                format!("{stage} shader: an argument of a type the runtime lacks")
            })?,
        };
        walk.arguments.push(if is_entry && index == 0 {
            "input".to_string()
        } else {
            argument_name.clone()
        });
        // The first argument of an entry point is the struct the previous stage
        // filled or the vertex attributes; it is called `input` because the
        // source name is the compiler's.
        parameters.push(if is_entry && index == 0 {
            format!("input: {argument_type}")
        } else {
            format!("{argument_name}: {argument_type}")
        });
    }
    // A helper reads its globals from parameters, so an entry point takes its
    // own globals and the globals of every helper it may call.
    let mut globals = used_globals(module, function);
    if is_entry {
        for (_, helper) in module.functions.iter() {
            for global in used_globals(module, helper) {
                if !globals.contains(&global) {
                    globals.push(global);
                }
            }
        }
        globals.sort_by_key(|handle| handle.index());
    }
    for global in globals {
        let variable = &module.global_variables[global];
        let global_name = walk.global_name(global);
        let global_type = match &module.types[variable.ty].inner {
            naga::TypeInner::Image { .. } => {
                walk.import_runtime_name("Texture2d");
                "&Texture2d<'_>".to_string()
            }
            _ => {
                let Some(struct_name) = &module.types[variable.ty].name else {
                    return Err(format!("{stage} shader: an unnamed uniform block"));
                };
                format!("&{}", struct_name.clone())
            }
        };
        parameters.push(format!("{global_name}: {global_type}"));
    }
    let result = match &function.result {
        Some(result) => rust_type(module, result.ty)
            .ok_or_else(|| format!("{stage} shader: a result of a type the runtime lacks"))?,
        None => "()".to_string(),
    };
    let mut lines = vec![
        format!("/// The {function_name} function."),
        // Generated code keeps its brackets and early returns, and a shader
        // value the source never reads turns into an unused parameter. The
        // lints that dislike these three things are about hand-written code.
        "#[allow(clippy::all, unused)]".to_string(),
        format!("pub fn {function_name}("),
    ];
    for parameter in &parameters {
        lines.push(format!("    {parameter},"));
    }
    lines.push(format!(") -> {result} {{"));
    for line in walk.body()? {
        lines.push(format!("    {line}"));
    }
    lines.push("}".to_string());
    Ok((lines.join("\n"), walk.reads_builtin))
}

/// One function being walked: its expressions, its names and the imports it
/// needs.
struct Walk<'a, 'i> {
    module: &'a naga::Module,
    stage: &'a str,
    imports: &'i mut Vec<String>,
    function: &'a naga::Function,
    arguments: Vec<String>,
    locals: Vec<String>,
    local_is_referenced: Vec<bool>,
    local_is_declared: Vec<bool>,
    expression_text_cache: Vec<Option<String>>,
    /// Whether the walk emitted a read of an argument the stage supplies, such
    /// as the fragment's own position.
    reads_builtin: bool,
}

impl<'a, 'i> Walk<'a, 'i> {
    fn new(
        module: &'a naga::Module,
        stage: &'a str,
        imports: &'i mut Vec<String>,
        function: &'a naga::Function,
    ) -> Self {
        let locals: Vec<String> = function
            .local_variables
            .iter()
            .map(|(handle, variable)| match &variable.name {
                Some(name) => to_rust_name(name),
                None => format!("local_{}", handle.index()),
            })
            .collect();
        // A local only matters when something loads it; a store nobody reads is
        // the compiler's own scaffolding.
        let mut local_is_referenced = vec![false; function.local_variables.len()];
        for (_, expression) in function.expressions.iter() {
            if let naga::Expression::Load { pointer } = expression {
                if let Some(local) = root_local(function, *pointer) {
                    local_is_referenced[local.index()] = true;
                }
            }
        }
        let expression_text_cache = vec![None; function.expressions.len()];
        let local_is_declared = vec![false; function.local_variables.len()];
        Self {
            module,
            stage,
            imports,
            function,
            arguments: Vec::new(),
            locals,
            local_is_referenced,
            local_is_declared,
            expression_text_cache,
            reads_builtin: false,
        }
    }

    fn import_runtime_name(&mut self, runtime_name: &'static str) {
        if !self
            .imports
            .iter()
            .any(|imported_name| imported_name == runtime_name)
        {
            self.imports.push(runtime_name.to_string());
            self.imports.sort_unstable();
        }
    }

    fn global_name(&self, handle: naga::Handle<naga::GlobalVariable>) -> String {
        match &self.module.global_variables[handle].name {
            Some(name) => to_rust_name(name),
            None => format!("global_{}", handle.index()),
        }
    }

    fn body(&mut self) -> Result<Vec<String>, String> {
        let statements: Vec<naga::Statement> = self.function.body.iter().cloned().collect();
        let mut lines = Vec::new();
        // Some locals are declared before the statements. A branch writes one
        // of them, or the code writes it field by field, and a `let` inside a
        // branch would go out of scope before the code that reads it. The rest
        // become `let`s where they are first stored.
        for (index, variable) in self.function.local_variables.iter() {
            if !self.local_is_referenced[index.index()] {
                continue;
            }
            let needs_declaration = variable.init.is_some()
                || is_written_by_field(self.function, &statements, index)
                || is_written_in_a_branch(self.function, &statements, index);
            if !needs_declaration {
                continue;
            }
            let Some(rust_type_name) = rust_type(self.module, variable.ty) else {
                return Err(format!(
                    "{} shader: a local of a type the runtime lacks",
                    self.stage
                ));
            };
            let initial_text = match variable.init {
                Some(init) => Some(self.expression(init)?),
                None => None,
            };
            if needs_declaration {
                let initializer_text = match initial_text {
                    Some(init) => init,
                    None => "Default::default()".to_string(),
                };
                lines.push(format!(
                    "let mut {}: {} = {initializer_text};",
                    self.locals[index.index()],
                    rust_type_name
                ));
                self.local_is_declared[index.index()] = true;
            }
        }
        self.statements(&statements, &mut lines)?;
        Ok(lines)
    }

    /// The statements of one block, in order.
    fn statements(
        &mut self,
        statements: &[naga::Statement],
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        let mut statement_index = 0;
        while statement_index < statements.len() {
            let statement = statements[statement_index].clone();
            match statement {
                naga::Statement::Emit(_) => {}
                naga::Statement::Store { pointer, value } => {
                    lines.extend(self.store(pointer, value)?);
                }
                naga::Statement::Call {
                    function,
                    arguments,
                    result,
                } => {
                    let call = self.call_text(function, &arguments)?;
                    let next_statement = statements.get(statement_index + 1).cloned();
                    let store_target = match (next_statement, result) {
                        (Some(naga::Statement::Store { pointer, value }), Some(_result))
                            if matches!(
                                self.function.expressions[value],
                                naga::Expression::CallResult(callee) if callee == function
                            ) =>
                        {
                            store_local(self.function, pointer)
                        }
                        _ => None,
                    };
                    match store_target {
                        Some(local) if self.local_is_referenced[local.index()] => {
                            let mut assignment_lines = Vec::new();
                            self.assign(local, &call, &mut assignment_lines);
                            lines.extend(assignment_lines);
                            statement_index += 1;
                        }
                        _ => lines.push(format!("{call};")),
                    }
                }
                naga::Statement::If {
                    condition,
                    accept,
                    reject,
                } => {
                    let condition_text = self.expression(condition)?;
                    lines.push(format!("if {condition_text} {{"));
                    self.block(&accept, lines)?;
                    if reject.is_empty() {
                        lines.push("}".to_string());
                    } else {
                        lines.push("} else {".to_string());
                        self.block(&reject, lines)?;
                        lines.push("}".to_string());
                    }
                }
                naga::Statement::Return { value } => match value {
                    Some(value) => lines.push(format!("return {};", self.expression(value)?)),
                    None => lines.push("return;".to_string()),
                },
                naga::Statement::Block(block) => {
                    self.block(&block, lines)?;
                }
                naga::Statement::Loop { body, break_if, .. } => {
                    lines.push("loop {".to_string());
                    self.block(&body, lines)?;
                    if let Some(condition) = break_if {
                        let condition_text = self.expression(condition)?;
                        lines.push(format!("    if {condition_text} {{"));
                        lines.push("        break;".to_string());
                        lines.push("    }".to_string());
                    }
                    lines.push("}".to_string());
                }
                naga::Statement::Break => lines.push("break;".to_string()),
                naga::Statement::Continue => lines.push("continue;".to_string()),
                other => {
                    return Err(format!(
                        "{} shader: the emitter does not cover the {} statement",
                        self.stage,
                        variant_name(&format!("{other:?}"))
                    ))
                }
            }
            statement_index += 1;
        }
        Ok(())
    }

    /// A block, indented one level deeper than the statement that opens it.
    fn block(&mut self, block: &naga::Block, lines: &mut Vec<String>) -> Result<(), String> {
        let statements: Vec<naga::Statement> = block.iter().cloned().collect();
        let mut block_lines = Vec::new();
        self.statements(&statements, &mut block_lines)?;
        for line in block_lines {
            lines.push(format!("    {line}"));
        }
        Ok(())
    }

    /// The line that stores `value` in a local: a `let` the first time, an
    /// assignment afterwards.
    fn assign(
        &mut self,
        local: naga::Handle<naga::LocalVariable>,
        value_text: &str,
        lines: &mut Vec<String>,
    ) {
        let name = self.locals[local.index()].clone();
        if self.local_is_declared[local.index()] {
            lines.push(format!("{name} = {value_text};"));
        } else {
            lines.push(format!("let {name} = {value_text};"));
            self.local_is_declared[local.index()] = true;
        }
    }

    /// One store, as a `let`, a field assignment or a matrix element. A store
    /// nothing reads is dropped.
    fn store(
        &mut self,
        pointer: naga::Handle<naga::Expression>,
        value: naga::Handle<naga::Expression>,
    ) -> Result<Vec<String>, String> {
        // A store nothing reads is dropped before its value is walked, so what
        // the value reads - the fragment's own position, say - does not count as
        // read by the function either.
        let pointer_expression = self.function.expressions[pointer].clone();
        let local = match &pointer_expression {
            naga::Expression::LocalVariable(local) => Some(*local),
            _ => root_local(self.function, pointer),
        };
        if let Some(local) = local {
            if !self.local_is_referenced[local.index()] {
                return Ok(Vec::new());
            }
        }
        let value_text = self.expression(value)?;
        match pointer_expression {
            naga::Expression::LocalVariable(local) => {
                let mut lines = Vec::new();
                self.assign(local, &value_text, &mut lines);
                Ok(lines)
            }
            // Anything else points inside a value: a member, a channel or a
            // matrix column. The same walk that reads such a place also names
            // it for the store.
            _ => {
                if local.is_none() {
                    return Err(format!(
                        "{} shader: the emitter does not cover storing outside a local",
                        self.stage
                    ));
                }
                let place_text = self.expression(pointer)?;
                Ok(vec![format!("{place_text} = {value_text};")])
            }
        }
    }

    fn call_text(
        &mut self,
        function: naga::Handle<naga::Function>,
        arguments: &[naga::Handle<naga::Expression>],
    ) -> Result<String, String> {
        let callee = &self.module.functions[function];
        let Some(callee_name) = callee.name.clone() else {
            return Err(format!(
                "{} shader: a call to an unnamed function",
                self.stage
            ));
        };
        let callee_globals = used_globals(self.module, callee);
        let mut argument_texts = Vec::new();
        for argument in arguments {
            argument_texts.push(self.expression(*argument)?);
        }
        for global in callee_globals {
            argument_texts.push(self.global_name(global));
        }
        Ok(format!("{callee_name}({})", argument_texts.join(", ")))
    }

    fn expression(&mut self, handle: naga::Handle<naga::Expression>) -> Result<String, String> {
        if let Some(text) = &self.expression_text_cache[handle.index()] {
            return Ok(text.clone());
        }
        let expression = self.function.expressions[handle].clone();
        let text = match expression {
            naga::Expression::Literal(literal) => literal_text(literal)?,
            naga::Expression::Constant(constant) => {
                self.global_expression(self.module.constants[constant].init)?
            }
            naga::Expression::ZeroValue(_) => "Default::default()".to_string(),
            naga::Expression::FunctionArgument(index) => {
                // The stage supplies a builtin argument, not the mesh. The
                // fragment's own position is the one value the pixel loop would
                // otherwise be free to compute once per triangle.
                if let Some(argument) = self.function.arguments.get(index as usize) {
                    if matches!(argument.binding, Some(naga::Binding::BuiltIn(_))) {
                        self.reads_builtin = true;
                    }
                }
                self.arguments
                    .get(index as usize)
                    .cloned()
                    .ok_or_else(|| format!("{} shader: an unknown argument", self.stage))?
            }
            naga::Expression::GlobalVariable(global) => self.global_name(global),
            naga::Expression::LocalVariable(local) => self.locals[local.index()].clone(),
            naga::Expression::Load { pointer } => self.expression(pointer)?,
            naga::Expression::As { expr, kind, .. } => {
                let expr_text = self.expression(expr)?;
                let cast = match kind {
                    naga::ScalarKind::Float => "f32",
                    naga::ScalarKind::Uint => "u32",
                    naga::ScalarKind::Sint => "i32",
                    _ => {
                        return Err(format!(
                            "{} shader: the emitter does not cover this cast",
                            self.stage
                        ))
                    }
                };
                format!("({expr_text} as {cast})")
            }
            naga::Expression::Access { base, index } => {
                let base_text = self.expression(base)?;
                let index_text = self.expression(index)?;
                let is_array = self
                    .type_of(base)
                    .map(|ty| matches!(self.module.types[ty].inner, naga::TypeInner::Array { .. }))
                    .unwrap_or(false);
                if !is_array {
                    return Err(format!(
                        "{} shader: the emitter only indexes an array at runtime",
                        self.stage
                    ));
                }
                // A read past the end of a light list gives the default element
                // rather than a panic, the way a clamped sampler reads the edge.
                format!("{base_text}.get({index_text} as usize).copied().unwrap_or_default()")
            }
            naga::Expression::AccessIndex { base, index } => {
                let base_text = self.expression(base)?;
                match self.shape(base) {
                    Shape::Vector(_) => {
                        // A vector of floats names its channels; a vector of
                        // integers is an array and is indexed.
                        let has_float_channels = match self.type_of(base) {
                            Ok(ty) => matches!(
                                &self.module.types[ty].inner,
                                naga::TypeInner::Vector { scalar, .. }
                                    if scalar.kind == naga::ScalarKind::Float
                            ),
                            Err(_) => true,
                        };
                        if has_float_channels {
                            let axis = axis_name(index).ok_or_else(|| {
                                format!("{} shader: a vector index past its end", self.stage)
                            })?;
                            format!("{base_text}.{axis}")
                        } else {
                            format!("{base_text}[{index}]")
                        }
                    }
                    Shape::Matrix(_) => format!("{base_text}.columns[{index}]"),
                    _ => {
                        let base_type = self.type_of(base)?;
                        match &self.module.types[base_type].inner {
                            naga::TypeInner::Struct { .. } => {
                                if is_matrix_storage(self.module, base_type) {
                                    // The std140 wrapper around a matrix is the
                                    // matrix.
                                    base_text
                                } else {
                                    let member = self.member_name(base_type, index)?;
                                    format!("{base_text}.{member}")
                                }
                            }
                            // The array a std140 matrix is stored as, which the
                            // walk has already flattened to a matrix.
                            naga::TypeInner::Array { .. } => {
                                format!("{base_text}.columns[{index}]")
                            }
                            _ => {
                                return Err(format!(
                                    "{} shader: the emitter does not cover indexing this value",
                                    self.stage
                                ))
                            }
                        }
                    }
                }
            }
            naga::Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let vector_text = self.expression(vector)?;
                let vector_type = vector_type_name(size);
                self.import_runtime_name(vector_type);
                let mut components = Vec::new();
                for component in pattern.iter().take(component_count(size)) {
                    let axis = match component {
                        naga::SwizzleComponent::X => "x",
                        naga::SwizzleComponent::Y => "y",
                        naga::SwizzleComponent::Z => "z",
                        naga::SwizzleComponent::W => "w",
                    };
                    components.push(format!("{vector_text}.{axis}"));
                }
                format!("{vector_type}::new({})", components.join(", "))
            }
            naga::Expression::Splat { size, value } => {
                let value_text = self.expression(value)?;
                let vector_type = vector_type_name(size);
                self.import_runtime_name(vector_type);
                let components = vec![value_text; component_count(size)];
                format!("{vector_type}::new({})", components.join(", "))
            }
            naga::Expression::Compose { ty, components } => {
                let mut component_texts = Vec::new();
                for component in &components {
                    component_texts.push(self.expression(*component)?);
                }
                match &self.module.types[ty].inner {
                    naga::TypeInner::Array { .. } => format!("[{}]", component_texts.join(", ")),
                    naga::TypeInner::Vector { size, .. } => {
                        let vector_type = vector_type_name(*size);
                        self.import_runtime_name(vector_type);
                        // A component that is itself a vector is spelled out one
                        // channel at a time, which is how a vec4 is built from a
                        // vec3 and an alpha.
                        let mut channel_texts = Vec::new();
                        for (component, text) in components.iter().zip(component_texts) {
                            let component_width = self
                                .type_of(*component)
                                .ok()
                                .and_then(|ty| match self.module.types[ty].inner {
                                    naga::TypeInner::Vector { size, .. } => {
                                        Some(component_count(size))
                                    }
                                    _ => None,
                                })
                                .unwrap_or(1);
                            if component_width > 1 {
                                for axis in ["x", "y", "z", "w"].iter().take(component_width) {
                                    channel_texts.push(format!("{text}.{axis}"));
                                }
                            } else {
                                channel_texts.push(text);
                            }
                        }
                        format!("{vector_type}::new({})", channel_texts.join(", "))
                    }
                    naga::TypeInner::Matrix { columns, rows, .. } => {
                        // A matrix is built either from one vector per column or,
                        // as std140 gives it, from every number column by column.
                        let matrix_type = matrix_type_name(*columns);
                        self.import_runtime_name(matrix_type);
                        if components.len() == component_count(*columns) {
                            format!(
                                "{matrix_type}::from_columns([{}])",
                                component_texts.join(", ")
                            )
                        } else {
                            let column_type = vector_type_name(*rows);
                            self.import_runtime_name(column_type);
                            let mut column_texts = Vec::new();
                            for group in component_texts.chunks(component_count(*rows)) {
                                column_texts
                                    .push(format!("{column_type}::new({})", group.join(", ")));
                            }
                            format!("{matrix_type}::from_columns([{}])", column_texts.join(", "))
                        }
                    }
                    naga::TypeInner::Struct { members, .. } => {
                        let Some(struct_name) = &self.module.types[ty].name else {
                            return Err(format!(
                                "{stage} shader: an unnamed struct",
                                stage = self.stage
                            ));
                        };
                        let mut fields = Vec::new();
                        for (member, text) in members.iter().zip(component_texts) {
                            let Some(member_name) = &member.name else {
                                return Err(format!(
                                    "{} shader: an unnamed struct member",
                                    self.stage
                                ));
                            };
                            fields.push(format!("{member_name}: {text}"));
                        }
                        format!("{struct_name} {{ {} }}", fields.join(", "))
                    }
                    _ => {
                        return Err(format!(
                            "{} shader: the emitter does not cover composing a value",
                            self.stage
                        ))
                    }
                }
            }
            naga::Expression::ImageSample {
                image, coordinate, ..
            } => {
                self.import_runtime_name("Texture2d");
                let image_text = self.expression(image)?;
                let coordinate_text = self.expression(coordinate)?;
                format!("{image_text}.sample_nearest({coordinate_text})")
            }
            naga::Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                ..
            } => self.math_text(handle, fun, arg, arg1, arg2)?,
            naga::Expression::Unary { op, expr } => {
                let expr_text = self.expression(expr)?;
                match op {
                    naga::UnaryOperator::Negate => format!("(-{expr_text})"),
                    naga::UnaryOperator::LogicalNot => format!("(!{expr_text})"),
                    naga::UnaryOperator::BitwiseNot => format!("(!{expr_text})"),
                }
            }
            naga::Expression::Binary { op, left, right } => {
                let left_shape = self.shape(left);
                let right_shape = self.shape(right);
                if left_shape.is_matrix() || right_shape.is_matrix() {
                    let left_text = self.expression(left)?;
                    let right_text = self.expression(right)?;
                    match (left_shape, right_shape, op) {
                        (Shape::Matrix(_), Shape::Vector(_), naga::BinaryOperator::Multiply) => {
                            format!("{left_text}.mul_vec({right_text})")
                        }
                        (Shape::Vector(_), Shape::Matrix(_), naga::BinaryOperator::Multiply) => {
                            format!("{right_text}.mul_row_vec({left_text})")
                        }
                        (Shape::Matrix(_), Shape::Matrix(_), naga::BinaryOperator::Multiply) => {
                            format!("{left_text}.mul_mat(&{right_text})")
                        }
                        _ => {
                            return Err(format!(
                                "{} shader: the emitter does not cover a {:?} product",
                                self.stage, left_shape
                            ))
                        }
                    }
                } else {
                    let left_text = self.expression(left)?;
                    let right_text = self.expression(right)?;
                    let operator = binary_operator(op)?;
                    format!("({left_text} {operator} {right_text})")
                }
            }
            naga::Expression::Select {
                condition,
                accept,
                reject,
            } => {
                let condition_text = self.expression(condition)?;
                let accept_text = self.expression(accept)?;
                let reject_text = self.expression(reject)?;
                self.import_runtime_name("select");
                format!("select({condition_text}, {accept_text}, {reject_text})")
            }
            other => {
                return Err(format!(
                    "{} shader: the emitter does not cover the {} expression",
                    self.stage,
                    variant_name(&format!("{other:?}"))
                ))
            }
        };
        self.expression_text_cache[handle.index()] = Some(text.clone());
        Ok(text)
    }

    /// The text of an expression from the module's constant expressions, which
    /// is where a `const` keeps its value. The walk's cache is per function, so
    /// these are rendered separately.
    fn global_expression(
        &mut self,
        handle: naga::Handle<naga::Expression>,
    ) -> Result<String, String> {
        match self.module.global_expressions[handle].clone() {
            naga::Expression::Literal(literal) => literal_text(literal),
            naga::Expression::ZeroValue(_) => Ok("Default::default()".to_string()),
            naga::Expression::Compose { ty, components } => {
                let mut component_texts = Vec::new();
                for component in &components {
                    component_texts.push(self.global_expression(*component)?);
                }
                match &self.module.types[ty].inner {
                    naga::TypeInner::Array { .. } => {
                        Ok(format!("[{}]", component_texts.join(", ")))
                    }
                    naga::TypeInner::Vector { size, .. } => {
                        let vector_type = vector_type_name(*size);
                        self.import_runtime_name(vector_type);
                        Ok(format!(
                            "{vector_type}::new({})",
                            component_texts.join(", ")
                        ))
                    }
                    _ => Err(format!(
                        "{} shader: the emitter does not cover a constant of this shape",
                        self.stage
                    )),
                }
            }
            other => Err(format!(
                "{} shader: the emitter does not cover the {} constant",
                self.stage,
                variant_name(&format!("{other:?}"))
            )),
        }
    }

    fn math_text(
        &mut self,
        _handle: naga::Handle<naga::Expression>,
        fun: naga::MathFunction,
        arg: naga::Handle<naga::Expression>,
        arg1: Option<naga::Handle<naga::Expression>>,
        arg2: Option<naga::Handle<naga::Expression>>,
    ) -> Result<String, String> {
        let first = self.expression(arg)?;
        let second = match arg1 {
            Some(handle) => Some(self.expression(handle)?),
            None => None,
        };
        let is_scalar = self.is_scalar(arg)?;
        let runtime_name = match fun {
            naga::MathFunction::Dot => "dot",
            naga::MathFunction::Cross => "cross",
            naga::MathFunction::Distance => "distance",
            naga::MathFunction::Length => "length",
            naga::MathFunction::Normalize => "normalize",
            naga::MathFunction::Exp => "exp",
            naga::MathFunction::Sqrt => "sqrt",
            naga::MathFunction::Saturate => {
                if is_scalar {
                    self.import_runtime_name("clamp_scalar");
                    return Ok(format!("clamp_scalar({first}, 0.0_f32, 1.0_f32)"));
                }
                "saturate"
            }
            naga::MathFunction::Pow => "pow",
            naga::MathFunction::Step => "step",
            naga::MathFunction::SmoothStep => "smoothstep",
            // A transpose is a method on the matrix, not a free function: the
            // runtime holds the columns and swaps rows for columns.
            naga::MathFunction::Transpose => {
                return Ok(format!("{first}.transpose()"));
            }
            // The scalar forms of these are Rust's own methods.
            naga::MathFunction::Abs => {
                return Ok(format!("{first}.abs()"));
            }
            naga::MathFunction::Min | naga::MathFunction::Max if is_scalar => {
                let method_name = if fun == naga::MathFunction::Min {
                    "min"
                } else {
                    "max"
                };
                let Some(second) = second else {
                    return Err(format!(
                        "{} shader: a {method_name} without its other side",
                        self.stage
                    ));
                };
                return Ok(format!("{first}.{method_name}({second})"));
            }
            naga::MathFunction::Min => "min",
            naga::MathFunction::Max => "max",
            naga::MathFunction::Clamp => {
                let third = match arg2 {
                    Some(handle) => self.expression(handle)?,
                    None => {
                        return Err(format!(
                            "{} shader: a clamp without its upper bound",
                            self.stage
                        ))
                    }
                };
                let Some(second) = second else {
                    return Err(format!(
                        "{} shader: a clamp without its lower bound",
                        self.stage
                    ));
                };
                let method_name = if is_scalar { "clamp_scalar" } else { "clamp" };
                self.import_runtime_name(method_name);
                return Ok(format!("{method_name}({first}, {second}, {third})"));
            }
            naga::MathFunction::Mix => {
                let third = match arg2 {
                    Some(handle) => handle,
                    None => return Err(format!("{} shader: a mix without its weight", self.stage)),
                };
                // A vector weight that is the same value in every channel is a
                // scalar weight, which is what the runtime's mix takes.
                let weight = match self.function.expressions[third].clone() {
                    naga::Expression::Splat { value, .. } => self.expression(value)?,
                    _ => self.expression(third)?,
                };
                let Some(second) = second else {
                    return Err(format!("{} shader: a mix without its target", self.stage));
                };
                self.import_runtime_name("mix");
                return Ok(format!("mix({first}, {second}, {weight})"));
            }
            other => {
                return Err(format!(
                    "{} shader: the emitter does not cover the {other:?} function",
                    self.stage
                ))
            }
        };
        self.import_runtime_name(runtime_name);
        match second {
            Some(second) => Ok(format!("{runtime_name}({first}, {second})")),
            None => Ok(format!("{runtime_name}({first})")),
        }
    }

    /// The Rust type handle of an expression, for the ones whose shape matters:
    /// a struct member, a scalar or a vector.
    fn type_of(
        &self,
        handle: naga::Handle<naga::Expression>,
    ) -> Result<naga::Handle<naga::Type>, String> {
        match &self.function.expressions[handle] {
            naga::Expression::FunctionArgument(index) => {
                Ok(self.function.arguments[*index as usize].ty)
            }
            naga::Expression::LocalVariable(local) => Ok(self.function.local_variables[*local].ty),
            naga::Expression::GlobalVariable(global) => {
                Ok(self.module.global_variables[*global].ty)
            }
            naga::Expression::Load { pointer } => self.type_of(*pointer),
            naga::Expression::Access { base, .. } => {
                let base_type = self.type_of(*base)?;
                match &self.module.types[base_type].inner {
                    naga::TypeInner::Array { base, .. } => Ok(*base),
                    _ => Err(format!(
                        "{} shader: the type of an indexed value is not known here",
                        self.stage
                    )),
                }
            }
            naga::Expression::Constant(constant) => Ok(self.module.constants[*constant].ty),
            naga::Expression::AccessIndex { base, index } => {
                let base_type = self.type_of(*base)?;
                match &self.module.types[base_type].inner {
                    naga::TypeInner::Struct { members, .. } => Ok(members[*index as usize].ty),
                    naga::TypeInner::Array { base, .. } => Ok(*base),
                    _ => Err(format!(
                        "{} shader: the emitter does not cover indexing this value",
                        self.stage
                    )),
                }
            }
            naga::Expression::Compose { ty, .. } => Ok(*ty),
            other => Err(format!(
                "{} shader: the type of {} is not known here",
                self.stage,
                variant_name(&format!("{other:?}"))
            )),
        }
    }

    /// Whether an expression is a single number rather than a vector or a
    /// struct, which decides whether a saturate or a clamp is the scalar one.
    fn is_scalar(&self, handle: naga::Handle<naga::Expression>) -> Result<bool, String> {
        Ok(self.shape(handle) == Shape::Scalar)
    }

    /// What kind of value an expression is, which is what makes a product a
    /// vector product or a matrix one.
    fn shape(&self, handle: naga::Handle<naga::Expression>) -> Shape {
        match &self.function.expressions[handle] {
            naga::Expression::Literal(_) => Shape::Scalar,
            naga::Expression::Splat { size, .. } | naga::Expression::Swizzle { size, .. } => {
                Shape::Vector(component_count(*size))
            }
            naga::Expression::ImageSample { .. } => Shape::Vector(4),
            naga::Expression::Binary { left, .. } => self.shape(*left),
            naga::Expression::Unary { expr, .. } => self.shape(*expr),
            naga::Expression::Select { accept, .. } => self.shape(*accept),
            naga::Expression::Math { fun, arg, .. } => match fun {
                naga::MathFunction::Dot
                | naga::MathFunction::Length
                | naga::MathFunction::Distance => Shape::Scalar,
                _ => self.shape(*arg),
            },
            naga::Expression::AccessIndex { base, .. } => match self.shape(*base) {
                Shape::Vector(_) => Shape::Scalar,
                Shape::Matrix(rows) => Shape::Vector(rows),
                _ => match self.type_of(handle) {
                    Ok(ty) => shape_of_type(self.module, ty),
                    Err(_) => Shape::Other,
                },
            },
            other => match self.type_of(handle) {
                Ok(ty) => shape_of_type(self.module, ty),
                Err(_) => {
                    let _ = other;
                    Shape::Other
                }
            },
        }
    }

    /// The member name at `index` of a struct type.
    fn member_name(&self, ty: naga::Handle<naga::Type>, index: u32) -> Result<String, String> {
        let naga::TypeInner::Struct { members, .. } = &self.module.types[ty].inner else {
            return Err(format!(
                "{} shader: a member of something that is not a struct",
                self.stage
            ));
        };
        match &members[index as usize].name {
            Some(name) => Ok(name.clone()),
            None => Err(format!("{} shader: an unnamed struct member", self.stage)),
        }
    }
}

/// The local a store pointer writes through, or `None` when it writes a value
/// the walk cannot name.
fn root_local(
    function: &naga::Function,
    pointer: naga::Handle<naga::Expression>,
) -> Option<naga::Handle<naga::LocalVariable>> {
    match &function.expressions[pointer] {
        naga::Expression::LocalVariable(local) => Some(*local),
        naga::Expression::AccessIndex { base, .. } => root_local(function, *base),
        _ => None,
    }
}

/// The local a store pointer writes, when the pointer names one directly.
fn store_local(
    function: &naga::Function,
    pointer: naga::Handle<naga::Expression>,
) -> Option<naga::Handle<naga::LocalVariable>> {
    match &function.expressions[pointer] {
        naga::Expression::LocalVariable(local) => Some(*local),
        _ => None,
    }
}

/// Whether `pointer` is a store into some value's member, channel or column
/// rather than into the local itself: the local is written field by field.
fn is_written_by_field(
    function: &naga::Function,
    statements: &[naga::Statement],
    local: naga::Handle<naga::LocalVariable>,
) -> bool {
    statements.iter().any(|statement| {
        if let naga::Statement::Store { pointer, .. } = statement.clone() {
            matches!(root_local(function, pointer), Some(root) if root == local)
                && matches!(
                    function.expressions[pointer],
                    naga::Expression::AccessIndex { .. }
                )
        } else {
            false
        }
    })
}

/// Whether any branch writes the local, which means it cannot be bound with a
/// `let` inside that branch.
fn is_written_in_a_branch(
    function: &naga::Function,
    statements: &[naga::Statement],
    local: naga::Handle<naga::LocalVariable>,
) -> bool {
    statements.iter().any(|statement| match statement.clone() {
        naga::Statement::If { accept, reject, .. } => {
            (!accept.is_empty() && branch_writes(function, &accept, local))
                || (!reject.is_empty() && branch_writes(function, &reject, local))
        }
        naga::Statement::Block(block) => {
            !block.is_empty() && branch_writes(function, &block, local)
        }
        naga::Statement::Loop { body, .. } => {
            !body.is_empty() && branch_writes(function, &body, local)
        }
        _ => false,
    })
}

/// Whether a nested block writes the local at all.
fn branch_writes(
    function: &naga::Function,
    block: &naga::Block,
    local: naga::Handle<naga::LocalVariable>,
) -> bool {
    let statements: Vec<naga::Statement> = block.iter().cloned().collect();
    statements.iter().any(|statement| match statement.clone() {
        naga::Statement::Store { pointer, .. } => {
            matches!(root_local(function, pointer), Some(root) if root == local)
        }
        naga::Statement::If { accept, reject, .. } => {
            (!accept.is_empty() && branch_writes(function, &accept, local))
                || (!reject.is_empty() && branch_writes(function, &reject, local))
        }
        naga::Statement::Block(inner_block) => {
            !inner_block.is_empty() && branch_writes(function, &inner_block, local)
        }
        naga::Statement::Loop { body, .. } => {
            !body.is_empty() && branch_writes(function, &body, local)
        }
        _ => false,
    })
}

/// Whether a struct type is the std140 wrapper a matrix arrives in: one member
/// holding four vectors, which the runtime holds as a matrix instead.
fn is_matrix_storage(module: &naga::Module, ty: naga::Handle<naga::Type>) -> bool {
    let naga::TypeInner::Struct { members, .. } = &module.types[ty].inner else {
        return false;
    };
    if members.len() != 1 {
        return false;
    }
    matches!(
        &module.types[members[0].ty].inner,
        naga::TypeInner::Array { base, .. }
            if matches!(
                &module.types[*base].inner,
                naga::TypeInner::Vector { size: naga::VectorSize::Quad, .. }
            )
    )
}

/// What kind of value an expression is, as far as the walk needs to know: what
/// a product or an index means depends on it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shape {
    /// A single number.
    Scalar,
    /// A vector of this many channels.
    Vector(usize),
    /// A matrix of this many rows, which is also the width of a column.
    Matrix(usize),
    /// A struct, or something the walk cannot see through.
    Other,
}

impl Shape {
    fn is_matrix(self) -> bool {
        matches!(self, Shape::Matrix(_))
    }
}

/// What kind of value a type holds.
fn shape_of_type(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Shape {
    match &module.types[ty].inner {
        naga::TypeInner::Scalar(_) => Shape::Scalar,
        naga::TypeInner::Vector { size, .. } => Shape::Vector(component_count(*size)),
        naga::TypeInner::Matrix { rows, .. } => Shape::Matrix(component_count(*rows)),
        _ => Shape::Other,
    }
}

/// The axis letter a vector channel is named by.
fn axis_name(index: u32) -> Option<&'static str> {
    ["x", "y", "z", "w"].get(index as usize).copied()
}

/// Whether a struct member's name is the one the compiler gives the array a
/// std140 matrix is stored as. The name is synthetic and numbered per shader,
/// so the shape - one member, holding a matrix - is what tells them apart.
fn is_matrix_wrapper_member(name: Option<&str>) -> bool {
    matches!(name, Some(name) if name.starts_with("data_"))
}

/// Whether a name is one of the runtime library's own types, which a generated
/// module imports. A struct the shader declares is written in the same file, and
/// an array is written as Rust spells it, so neither is imported.
fn is_runtime_type(name: &str) -> bool {
    matches!(
        name,
        "Vec2" | "Vec3" | "Vec4" | "Mat3" | "Mat4" | "Texture2d" | "StorageBuffer"
    )
}

/// The runtime type a matrix size is held in.
fn matrix_type_name(columns: naga::VectorSize) -> &'static str {
    match columns {
        naga::VectorSize::Quad => "Mat4",
        _ => "Mat3",
    }
}

/// The name a WGSL identifier has in Rust: generated code keeps the source's
/// names, but a local is written in the language's own case.
fn to_rust_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// The first word of a `Debug` rendering, which is what an unsupported
/// construct is named after in the message.
fn variant_name(text: &str) -> String {
    text.split(['{', '(', ' '])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A literal as Rust source.
fn literal_text(literal: naga::Literal) -> Result<String, String> {
    let text = match literal {
        naga::Literal::F32(value) if value.is_finite() => format!("{value:?}_f32"),
        naga::Literal::F32(value) if value.is_sign_positive() => "f32::INFINITY".to_string(),
        naga::Literal::F32(_) => "f32::NEG_INFINITY".to_string(),
        naga::Literal::U32(value) => format!("{value}_u32"),
        naga::Literal::I32(value) => format!("{value}_i32"),
        naga::Literal::Bool(value) => format!("{value}"),
        other => format!("the {} literal", variant_name(&format!("{other:?}"))),
    };
    if text.starts_with("the ") {
        return Err(format!("the emitter does not cover {text}"));
    }
    Ok(text)
}

/// A binary operator as Rust's own spelling of it.
fn binary_operator(operator: naga::BinaryOperator) -> Result<&'static str, String> {
    use naga::BinaryOperator as B;
    Ok(match operator {
        B::Add => "+",
        B::Subtract => "-",
        B::Multiply => "*",
        B::Divide => "/",
        B::Modulo => "%",
        B::Equal => "==",
        B::NotEqual => "!=",
        B::Less => "<",
        B::LessEqual => "<=",
        B::Greater => ">",
        B::GreaterEqual => ">=",
        B::LogicalAnd => "&&",
        B::LogicalOr => "||",
        B::And => "&",
        B::InclusiveOr => "|",
        B::ExclusiveOr => "^",
        B::ShiftLeft => "<<",
        B::ShiftRight => ">>",
    })
}

/// How many components a vector size has.
fn component_count(size: naga::VectorSize) -> usize {
    match size {
        naga::VectorSize::Bi => 2,
        naga::VectorSize::Tri => 3,
        naga::VectorSize::Quad => 4,
    }
}

/// The runtime type a vector size is held in.
fn vector_type_name(size: naga::VectorSize) -> &'static str {
    match size {
        naga::VectorSize::Bi => "Vec2",
        naga::VectorSize::Tri => "Vec3",
        naga::VectorSize::Quad => "Vec4",
    }
}

// =============================================================================
// Tests
// =============================================================================
#[cfg(test)]
mod tests {
    use super::*;

    /// The built-in shaders, as the shaders crate ships them.
    const SHADER_ROOT: &str = "../../../../pill_rendering_core/modules/runtime/shaders/res/shaders";

    fn read(relative: &str) -> String {
        let path = std::path::Path::new(SHADER_ROOT).join(relative);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{} does not read: {error}", path.display()))
    }

    /// Every built-in pair parses and validates.
    #[test]
    fn every_built_in_shader_parses() {
        for (vertex, fragment) in [
            (
                "common_shaders/default_vertex.wgsl",
                "builtin_shaders/unlit_fragment.wgsl",
            ),
            (
                "common_shaders/default_vertex.wgsl",
                "builtin_shaders/lambert_fragment.wgsl",
            ),
            (
                "common_shaders/default_vertex.wgsl",
                "builtin_shaders/toon_fragment.wgsl",
            ),
        ] {
            let program = Program::parse(&read(vertex), &read(fragment))
                .unwrap_or_else(|error| panic!("{vertex} + {fragment}: {error}"));
            assert!(
                !program.bindings.is_empty(),
                "{fragment} declares no binding"
            );
        }
    }

    /// The vertex stage reads the model matrix from instance attributes, so it
    /// has expressions that run once per instance.
    #[test]
    fn the_vertex_stage_runs_part_of_itself_per_instance() {
        let program = Program::parse(
            &read("common_shaders/default_vertex.wgsl"),
            &read("builtin_shaders/unlit_fragment.wgsl"),
        )
        .expect("the default vertex stage");
        assert!(
            program.vertex_levels.contains(&Level::PerInstance),
            "no expression of the default vertex stage is per instance"
        );
        assert!(
            program.vertex_levels.contains(&Level::Constant),
            "every expression of the default vertex stage is something else"
        );
    }

    /// The fragment stage reads interpolated varyings, so part of it runs per
    /// pixel and none of it runs per vertex.
    #[test]
    fn the_fragment_stage_runs_per_pixel() {
        let program = Program::parse(
            &read("common_shaders/default_vertex.wgsl"),
            &read("builtin_shaders/unlit_fragment.wgsl"),
        )
        .expect("the unlit fragment stage");
        assert!(
            program.fragment_expressions_at_least(Level::PerPixel) > 0,
            "the fragment stage has no per-pixel expression"
        );
        assert!(
            !program.fragment_levels.contains(&Level::PerVertex),
            "a fragment stage cannot run per vertex"
        );
    }

    /// A shader binds textures, samplers and uniform blocks, and the analysis
    /// names each one.
    #[test]
    fn the_bindings_are_named_with_their_group_and_kind() {
        let program = Program::parse(
            &read("common_shaders/default_vertex.wgsl"),
            &read("builtin_shaders/lambert_fragment.wgsl"),
        )
        .expect("the lambert fragment stage");
        assert!(
            program
                .bindings
                .iter()
                .any(|binding| binding.kind == BindingKind::Texture),
            "the fragment stage samples no texture"
        );
        assert!(
            program
                .bindings
                .iter()
                .any(|binding| binding.kind == BindingKind::Uniform),
            "the shader binds no uniform block"
        );
        assert!(
            program
                .bindings
                .iter()
                .any(|binding| binding.name == "camera_0"),
            "the camera block is not named"
        );
    }

    /// A shader that does not parse is refused with its stage named.
    #[test]
    fn a_broken_shader_is_refused_with_its_stage() {
        let error =
            Program::parse("this is not wgsl", "also not wgsl").expect_err("two broken stages");
        assert!(error.contains("vertex shader"), "{error}");
    }

    /// A std140 matrix arrives as an array of four `vec4`s and is held as a
    /// `Mat4`, which is what the shader's arithmetic means.
    #[test]
    fn a_matrix_storage_array_becomes_a_matrix() {
        let program = Program::parse(
            &read("common_shaders/default_vertex.wgsl"),
            &read("builtin_shaders/unlit_fragment.wgsl"),
        )
        .expect("the default vertex stage");
        let camera_block = program
            .structs
            .iter()
            .find(|layout| layout.name == "CameraParams_std140_0")
            .expect("the camera block");
        assert!(
            camera_block
                .members
                .iter()
                .any(|(name, rust)| name == "camera_view_projection_0" && rust == "Mat4"),
            "the view-projection member is not a matrix: {camera_block:?}"
        );
        assert!(
            camera_block.members.iter().any(|(_, rust)| rust == "Vec3"),
            "the camera block holds no vector: {camera_block:?}"
        );
    }

    /// The varyings a fragment stage reads are structs of vectors too, so the
    /// emitter can build both sides of the interface from one list.
    #[test]
    fn the_varying_structs_are_listed_with_their_rust_types() {
        let program = Program::parse(
            &read("common_shaders/default_vertex.wgsl"),
            &read("builtin_shaders/lambert_fragment.wgsl"),
        )
        .expect("the lambert fragment stage");
        let varyings = program
            .structs
            .iter()
            .find(|layout| layout.name == "LitVaryings_0")
            .expect("the lit varyings");
        assert!(
            varyings
                .members
                .iter()
                .any(|(name, rust)| name == "world_position_0" && rust == "Vec3"),
            "the world position varying is missing: {varyings:?}"
        );
    }

    const UNLIT: (&str, &str) = (
        "common_shaders/default_vertex.wgsl",
        "builtin_shaders/unlit_fragment.wgsl",
    );

    /// The committed module is what the emitter writes today: the data, both
    /// stages' functions and the shader's description in one file.
    #[test]
    fn the_committed_module_matches_the_emitter() {
        let emitted = emit_shader_module("unlit", &read(UNLIT.0), &read(UNLIT.1))
            .expect("the unlit shader emits");
        let committed = std::fs::read_to_string("../shader_generated/generated/unlit.rs")
            .expect("the committed module reads");
        assert_eq!(
            emitted, committed,
            "../shader_generated/generated/unlit.rs is stale: run `cargo test -p pill_shader_translator -- --ignored`"
        );
    }

    /// Writes the committed modules again. Run it after changing the emitter or
    /// the shader, never during a normal test run.
    #[test]
    #[ignore = "writes the committed modules"]
    fn regenerate_the_committed_modules() {
        let emitted = emit_shader_module("unlit", &read(UNLIT.0), &read(UNLIT.1))
            .expect("the unlit shader emits");
        std::fs::create_dir_all("../shader_generated/generated").expect("the generated folder");
        std::fs::write("../shader_generated/generated/unlit.rs", emitted)
            .expect("the unlit module writes");
    }

    /// Writes the lit shader's module. Run it after the walk grows, never
    /// during a normal test run.
    #[test]
    #[ignore = "writes a committed module"]
    fn regenerate_the_lit_module() {
        let emitted = emit_shader_module(
            "lambert",
            &read(UNLIT.0),
            &read("builtin_shaders/lambert_fragment.wgsl"),
        )
        .expect("the lambert shader emits");
        std::fs::create_dir_all("../shader_generated/generated").expect("the generated folder");
        std::fs::write("../shader_generated/generated/lambert.rs", emitted)
            .expect("the lambert module writes");
    }

    /// Writes the two remaining lit shaders' modules. Run it after the walk
    /// grows, never during a normal test run.
    #[test]
    #[ignore = "writes a committed module"]
    fn regenerate_the_remaining_modules() {
        for (name, fragment) in [
            ("toon", "builtin_shaders/toon_fragment.wgsl"),
            ("simple_lit", "simple_pipeline/default_lit_fragment.wgsl"),
        ] {
            let emitted = emit_shader_module(name, &read(UNLIT.0), &read(fragment))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            std::fs::create_dir_all("../shader_generated/generated").expect("the generated folder");
            std::fs::write(format!("../shader_generated/generated/{name}.rs"), emitted)
                .unwrap_or_else(|error| panic!("{name} does not write: {error}"));
        }
    }

    /// The two remaining lit shaders' committed modules are what the walk
    /// writes today.
    #[test]
    fn the_committed_remaining_modules_match_the_emitter() {
        for (name, fragment, expected) in [
            (
                "toon",
                "builtin_shaders/toon_fragment.wgsl",
                "(band_0 as usize)",
            ),
            (
                "simple_lit",
                "simple_pipeline/default_lit_fragment.wgsl",
                "specular_light_strength_0",
            ),
        ] {
            let emitted = emit_shader_module(name, &read(UNLIT.0), &read(fragment))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let committed =
                std::fs::read_to_string(format!("../shader_generated/generated/{name}.rs"))
                    .unwrap_or_else(|error| {
                        panic!("../shader_generated/generated/{name}.rs does not read: {error}")
                    });
            assert_eq!(
                emitted, committed,
                "../shader_generated/generated/{name}.rs is stale: run `cargo test -p pill_shader_translator -- --ignored`"
            );
            assert!(
                committed.contains(expected),
                "the {name} module is missing {expected}"
            );
        }
    }

    /// The remaining lit shaders' modules, included so they must compile.
    #[allow(dead_code)]
    mod generated_toon {
        include!("../../shader_generated/generated/toon.rs");
    }

    #[allow(dead_code)]
    mod generated_simple_lit {
        include!("../../shader_generated/generated/simple_lit.rs");
    }

    /// The lit shader's committed module is what the walk writes today: the
    /// light loop that indexes the uniform's array at runtime included.
    #[test]
    fn the_committed_lit_module_matches_the_emitter() {
        let emitted = emit_shader_module(
            "lambert",
            &read(UNLIT.0),
            &read("builtin_shaders/lambert_fragment.wgsl"),
        )
        .expect("the lambert shader emits");
        let committed = std::fs::read_to_string("../shader_generated/generated/lambert.rs")
            .expect("the lit module reads");
        assert_eq!(
            emitted, committed,
            "../shader_generated/generated/lambert.rs is stale: run `cargo test -p pill_shader_translator -- --ignored`"
        );
        assert!(
            committed.contains("loop {"),
            "the light loop is missing from the lit module"
        );
    }

    /// The lit shader's module, included so it must compile.
    #[allow(dead_code)]
    mod generated_lit {
        include!("../../shader_generated/generated/lambert.rs");
    }

    /// A shader whose fragment stage reads its own position says so, which is
    /// what stops a renderer shading a uniform triangle once.
    #[test]
    fn a_fragment_that_reads_its_position_says_so() {
        let fragment = r#"
struct PixelOutput_0 {
    @location(0) output_0 : vec4<f32>,
};

@fragment
fn fs_main(@builtin(position) position_0 : vec4<f32>) -> PixelOutput_0 {
    var result_0 : PixelOutput_0;
    result_0.output_0 = position_0;
    return result_0;
}
"#;
        let emitted = emit_shader_module("position_reader", &read(UNLIT.0), fragment)
            .expect("the position-reading shader emits");
        assert!(
            emitted.contains("reads_fragment_position: true"),
            "the shader's description does not report its position read"
        );
        // The built-ins pass the position but never read it, so the copy of it
        // the compiler makes into the varying struct does not count.
        let unlit = emit_shader_module("unlit", &read(UNLIT.0), &read(UNLIT.1))
            .expect("the unlit shader emits");
        assert!(
            unlit.contains("reads_fragment_position: false"),
            "the unlit shader reports a position read it does not make"
        );
    }

    /// The generated fragment computes a picture. A white texel, an unpainted
    /// tint and no fog come back white and opaque, which only holds if the walk
    /// placed every statement right.
    #[test]
    fn the_generated_fragment_computes() {
        use pill_shader_runtime::{Mat4, Texture2d, Vec2, Vec3, Vec4};
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let camera = generated_unlit::CameraParams_std140_0 {
            camera_position_0: Vec3::new(0.0, 0.0, -1.0),
            camera_view_projection_0: Mat4::identity(),
            camera_inverse_view_projection_0: Mat4::identity(),
        };
        let fog = generated_unlit::FogParams_std140_0 {
            color_0: Vec3::new(0.0, 0.0, 0.0),
            density_0: 0.0,
            wetness_0: 0.0,
        };
        let material = generated_unlit::MaterialParams_std140_0 {
            tint_0: Vec4::new(1.0, 1.0, 1.0, 1.0),
        };
        let input = generated_unlit::pixelInput_0 {
            tangent_space_position_0: Vec3::new(0.0, 0.0, 0.0),
            vertex_texture_coords_0: Vec2::new(0.5, 0.5),
            TBN_tangent_0: Vec3::new(1.0, 0.0, 0.0),
            TBN_bitangent_0: Vec3::new(0.0, 1.0, 0.0),
            TBN_normal_0: Vec3::new(0.0, 0.0, 1.0),
            world_position_1: Vec3::new(0.0, 0.0, 0.0),
        };

        let output = generated_unlit::fragment(
            &input,
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            &texture,
            &material,
            &camera,
            &fog,
        );
        assert!(
            output.output_0.x > 0.99,
            "a white texel is not white: {:?}",
            output.output_0
        );
        assert_eq!(output.output_0.w, 1.0);
    }

    /// The generated vertex stage places a vertex. With the model matrix and
    /// the view projection at the identity, a position arrives as itself and as
    /// its own clip position, and the varyings carry the attributes through.
    #[test]
    fn the_generated_vertex_places_a_vertex() {
        use pill_shader_runtime::{Mat4, Vec2, Vec3, Vec4};
        let input = generated_unlit::vertexInput_0 {
            vertex_position_0: Vec3::new(1.0, 2.0, 3.0),
            vertex_texture_coords_1: Vec2::new(0.5, 0.25),
            vertex_normal_0: Vec3::new(0.0, 0.0, 1.0),
            vertex_tangent_0: Vec3::new(1.0, 0.0, 0.0),
            vertex_bitangent_0: Vec3::new(0.0, 1.0, 0.0),
            model_row_0_0: Vec4::new(1.0, 0.0, 0.0, 0.0),
            model_row_1_0: Vec4::new(0.0, 1.0, 0.0, 0.0),
            model_row_2_0: Vec4::new(0.0, 0.0, 1.0, 0.0),
        };
        let camera = generated_unlit::CameraParams_std140_0 {
            camera_position_0: Vec3::new(0.0, 0.0, 0.0),
            camera_view_projection_0: Mat4::identity(),
            camera_inverse_view_projection_0: Mat4::identity(),
        };

        let varyings = generated_unlit::vertex(&input, &camera);
        assert_eq!(varyings.world_position_0, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(varyings.sv_position_0, Vec4::new(1.0, 2.0, 3.0, 1.0));
        assert_eq!(varyings.vertex_texture_coords_0, Vec2::new(0.5, 0.25));
        assert_eq!(varyings.TBN_normal_0, Vec3::new(0.0, 0.0, 1.0));
    }

    /// The generated module compiles, because it is included rather than
    /// trusted: a broken emitter fails here, not in the renderer.
    #[test]
    fn the_generated_module_compiles() {
        let emitted = emit_shader_module("unlit", &read(UNLIT.0), &read(UNLIT.1))
            .expect("the unlit shader emits");
        for expected in [
            "pub struct CameraParams_std140_0",
            "pub fn vertex(",
            "pub fn fragment(",
            "pub const SHADER_INFO",
        ] {
            assert!(
                emitted.contains(expected),
                "the generated module is missing {expected}"
            );
        }
        let compiled: fn() = generated_unlit::prove_it_compiles;
        compiled();
    }

    /// The module the tests above include.
    #[allow(dead_code)]
    mod generated_unlit {
        include!("../../shader_generated/generated/unlit.rs");

        /// A function that exists only if the module compiled.
        pub fn prove_it_compiles() {}
    }
}
