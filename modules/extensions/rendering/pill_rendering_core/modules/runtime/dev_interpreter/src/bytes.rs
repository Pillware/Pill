//! Reading a uniform buffer's bytes as the values a shader computes with, and
//! saying where a buffer's members sit.
//!
//! # Responsibilities
//!
//! - Turn the bytes a draw binds into a [`Value`] of the type the shader
//!   declares, member by member ([`read`]).
//! - Honour the layout the shader's own text fixes: each member's offset, an
//!   array's stride and a matrix's column stride.
//! - List the uniform buffers a stage declares and where each member of one
//!   sits, so a caller can write the bytes the shader reads ([`uniform_blocks`]).
//!
//! # Design
//!
//! The offsets are naga's, not a guess: the WGSL says where each member is
//! (`@align(16)` and the struct's own order), naga records it, and this module
//! reads at exactly that offset. A box that has nothing at an offset reads as
//! zero rather than as an error, because a truncated buffer is a draw that bound
//! too little, not a shader that cannot run.
//!
//! Every number is read as an `f32`, which is what a shader computes with; a
//! `u32` counter that a light loop compares against arrives as the same value,
//! exactly, for any count a shader can hold.

// External crates
use naga::{Handle, TypeInner};

// Current crate
use crate::value::{vector_size, Value};

// =============================================================================
// Read
// =============================================================================

/// Reads `bytes` as a value of `ty`.
///
/// # Errors
///
/// Returns the shape it cannot read from bytes - a pointer, an image, a
/// runtime-sized array.
pub fn read(module: &naga::Module, ty: Handle<naga::Type>, bytes: &[u8]) -> Result<Value, String> {
    match module.types[ty].inner.clone() {
        TypeInner::Scalar(scalar) => single(scalar, bytes),
        TypeInner::Vector { size, scalar } => {
            let count = vector_size(size);
            let numbers = (0..count)
                .map(|index| number(bytes.get(index * 4..).unwrap_or(&[])))
                .collect::<Result<Vec<f32>, String>>()?;
            match scalar.kind {
                naga::ScalarKind::Float | naga::ScalarKind::Sint | naga::ScalarKind::Uint => {
                    Ok(Value::Vector(numbers))
                }
                other => Err(format!("a {other:?} vector")),
            }
        }
        TypeInner::Matrix { columns, rows, .. } => {
            let column_count = vector_size(columns);
            let row_count = vector_size(rows);
            // A std140 matrix is stored as one `vec4` per column, so each column
            // starts 16 bytes after the one before it however long the column is.
            let mut decoded = Vec::with_capacity(column_count);
            for column in 0..column_count {
                let start = column * 16;
                let mut numbers = Vec::with_capacity(row_count);
                for row in 0..row_count {
                    numbers.push(number(bytes.get(start + row * 4..).unwrap_or(&[]))?);
                }
                decoded.push(numbers);
            }
            Ok(Value::Matrix(decoded))
        }
        TypeInner::Struct { members, .. } => {
            let mut values = Vec::with_capacity(members.len());
            for member in &members {
                let start = member.offset as usize;
                let rest = bytes.get(start..).unwrap_or(&[]);
                values.push(read(module, member.ty, rest)?);
            }
            Ok(Value::Struct(values))
        }
        TypeInner::Array { base, size, stride } => {
            let count = match size {
                naga::ArraySize::Constant(count) => count.get() as usize,
                naga::ArraySize::Pending(_) | naga::ArraySize::Dynamic => {
                    return Err("a runtime-sized array".to_string())
                }
            };
            let mut elements = Vec::with_capacity(count);
            for index in 0..count {
                let start = index * stride as usize;
                let rest = bytes.get(start..).unwrap_or(&[]);
                elements.push(read(module, base, rest)?);
            }
            Ok(Value::Array(elements))
        }
        other => Err(format!("a {other:?}")),
    }
}

/// One scalar of `scalar`'s kind, read from the first bytes.
fn single(scalar: naga::Scalar, bytes: &[u8]) -> Result<Value, String> {
    match scalar.kind {
        naga::ScalarKind::Float => Ok(Value::Float(number(bytes)?)),
        naga::ScalarKind::Sint => Ok(Value::Int(number(bytes)? as i32)),
        naga::ScalarKind::Uint => Ok(Value::Uint(number(bytes)? as u32)),
        naga::ScalarKind::Bool => Ok(Value::Bool(bytes.first().is_some_and(|byte| *byte != 0))),
        other => Err(format!("a {other:?} scalar")),
    }
}

/// One little-endian `f32` from the start of `bytes`, or zero when the buffer
/// ends before it.
fn number(bytes: &[u8]) -> Result<f32, String> {
    let Some(four) = bytes.get(0..4) else {
        return Ok(0.0);
    };
    let four: [u8; 4] = four
        .try_into()
        .map_err(|_| "four bytes that are not four".to_string())?;
    Ok(f32::from_le_bytes(four))
}

// =============================================================================
// Layout
// =============================================================================

/// One uniform buffer a stage declares, at the place the shader binds it.
pub struct UniformBlock {
    /// The block's name, as the shader names the global.
    pub name: String,
    /// The bind group the shader reads it through.
    pub group: u32,
    /// The binding within that group.
    pub binding: u32,
    /// The whole block's size in bytes.
    pub size: u32,
    /// The block's members in declaration order, empty for a block whose type
    /// is not a struct.
    pub members: Vec<BlockMember>,
}

/// One member of a uniform block: where it starts and how big it is.
pub struct BlockMember {
    /// The member's name, as the shader declares it.
    pub name: String,
    /// The member's offset from the start of the block, in bytes.
    pub offset: usize,
    /// The member's size in bytes.
    pub size: u32,
}

/// Every uniform buffer `module` declares, in declaration order.
///
/// # Errors
///
/// Returns what naga says about a type it cannot lay out.
pub fn uniform_blocks(module: &naga::Module) -> Result<Vec<UniformBlock>, String> {
    let layouter = layouter(module)?;
    let mut blocks = Vec::new();
    for (_, global) in module.global_variables.iter() {
        if global.space != naga::AddressSpace::Uniform {
            continue;
        }
        let Some(binding) = global.binding.as_ref() else {
            continue;
        };
        let members = match &module.types[global.ty].inner {
            TypeInner::Struct { members, .. } => members
                .iter()
                .map(|member| BlockMember {
                    name: member.name.clone().unwrap_or_default(),
                    offset: member.offset as usize,
                    size: layouter[member.ty].size,
                })
                .collect(),
            _ => Vec::new(),
        };
        blocks.push(UniformBlock {
            name: global.name.clone().unwrap_or_default(),
            group: binding.group,
            binding: binding.binding,
            size: layouter[global.ty].size,
            members,
        });
    }
    Ok(blocks)
}

/// A layouter that holds the size and the alignment of every type `module`
/// names.
fn layouter(module: &naga::Module) -> Result<naga::proc::Layouter, String> {
    let mut layouter = naga::proc::Layouter::default();
    layouter
        .update(naga::proc::GlobalCtx {
            types: &module.types,
            constants: &module.constants,
            overrides: &module.overrides,
            global_expressions: &module.global_expressions,
        })
        .map_err(|error| error.to_string())?;
    Ok(layouter)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of a uniform are read as the members the shader declares, at
    /// the offsets it declares them at.
    #[test]
    fn a_struct_reads_its_members_at_the_offsets_the_shader_declares() {
        let source = "struct Uniforms
{
    @align(16) colour : vec4<f32>,
    @align(4) density : f32,
    @align(16) counts : vec4<u32>,
};
@group(0) @binding(0) var<uniform> uniforms : Uniforms;
@fragment
fn fs_main() -> @location(0) vec4<f32>
{
    return uniforms.colour * uniforms.density + vec4<f32>(f32(uniforms.counts.y));
}";
        let module = naga::front::wgsl::parse_str(source).expect("the shader parses");
        let ty = module
            .global_variables
            .iter()
            .next()
            .expect("one global")
            .1
            .ty;

        let mut bytes = vec![0u8; 48];
        let mut write = |offset: usize, value: f32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        write(0, 1.0);
        write(8, 0.5);
        write(12, 0.25);
        write(16, 3.0);
        write(36, 7.0);

        let value = read(&module, ty, &bytes).expect("the bytes are a uniform");
        let Value::Struct(members) = value else {
            panic!("a struct is not {:?}", value);
        };
        assert_eq!(members[0], Value::Vector(vec![1.0, 0.0, 0.5, 0.25]));
        assert_eq!(members[1], Value::Float(3.0));
        assert_eq!(members[2], Value::Vector(vec![0.0, 7.0, 0.0, 0.0]));
    }

    /// An array of structs is read element by element, each at its own stride.
    #[test]
    fn an_array_of_structs_reads_each_element_at_its_stride() {
        let source = "struct Light
{
    @align(16) direction : vec3<f32>,
    @align(4) intensity : f32,
};
struct Lights
{
    @align(16) data : array<Light, 2>,
};
@group(0) @binding(0) var<uniform> lights : Lights;
@fragment
fn fs_main() -> @location(0) vec4<f32>
{
    return vec4<f32>(lights.data[1].direction, lights.data[1].intensity);
}";
        let module = naga::front::wgsl::parse_str(source).expect("the shader parses");
        let ty = module
            .global_variables
            .iter()
            .next()
            .expect("one global")
            .1
            .ty;
        let mut bytes = vec![0u8; 32];
        // The second light's direction and intensity, at twice the element
        // stride the shader declares.
        for (index, value) in [0.0f32, 1.0, 2.0, 0.75].iter().enumerate() {
            let offset = 16 + index * 4;
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        let value = read(&module, ty, &bytes).expect("the bytes are a uniform");
        let Value::Struct(members) = value else {
            panic!("a struct is not {:?}", value);
        };
        let Value::Array(lights) = &members[0] else {
            panic!("an array is not {:?}", members[0]);
        };
        assert_eq!(
            lights[1],
            Value::Struct(vec![Value::Vector(vec![0.0, 1.0, 2.0]), Value::Float(0.75)])
        );
        assert_eq!(
            lights[0],
            Value::Struct(vec![Value::Vector(vec![0.0, 0.0, 0.0]), Value::Float(0.0)])
        );
    }

    /// A buffer that ends before a member does reads the rest as zero, which is
    /// a draw that bound too little rather than a shader that cannot run.
    #[test]
    fn a_short_buffer_reads_zero_past_its_end() {
        let source = "struct Uniforms
{
    @align(16) colour : vec4<f32>,
};
@group(0) @binding(0) var<uniform> uniforms : Uniforms;
@fragment
fn fs_main() -> @location(0) vec4<f32>
{
    return uniforms.colour;
}";
        let module = naga::front::wgsl::parse_str(source).expect("the shader parses");
        let ty = module
            .global_variables
            .iter()
            .next()
            .expect("one global")
            .1
            .ty;
        let bytes = 1.0f32.to_le_bytes();
        let value = read(&module, ty, &bytes).expect("a short buffer still reads");
        assert_eq!(
            value,
            Value::Struct(vec![Value::Vector(vec![1.0, 0.0, 0.0, 0.0])])
        );
    }

    /// A block's members are listed at the offsets and sizes the shader
    /// declares, so a caller can write its bytes slot by slot.
    #[test]
    fn a_uniform_block_lists_its_members_where_the_shader_puts_them() {
        let source = "struct MaterialParams
{
    @align(16) tint : vec4<f32>,
    @align(16) specularity : vec4<f32>,
};
@group(2) @binding(0) var<uniform> material : MaterialParams;
@fragment
fn fs_main() -> @location(0) vec4<f32>
{
    return material.tint + material.specularity;
}";
        let module = naga::front::wgsl::parse_str(source).expect("the shader parses");
        let blocks = uniform_blocks(&module).expect("the module lays out");
        assert_eq!(blocks.len(), 1);
        let block = &blocks[0];
        assert_eq!(block.name, "material");
        assert_eq!((block.group, block.binding), (2, 0));
        assert_eq!(block.size, 32);
        let members: Vec<(&str, usize, u32)> = block
            .members
            .iter()
            .map(|member| (member.name.as_str(), member.offset, member.size))
            .collect();
        assert_eq!(members, [("tint", 0, 16), ("specularity", 16, 16)]);
    }
}
