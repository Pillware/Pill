//! What a shader's values are while it is interpreted, and what its globals
//! hold for one draw.
//!
//! # Responsibilities
//!
//! - Hold one value of any shape a shader computes with ([`Value`]): a number, a
//!   vector, a matrix, a struct or an array.
//! - Build the zero of any type the shader declares: what a local of that type
//!   holds before it is written, and what a zero-value expression gives.
//! - Hold what a shader's globals are bound to for one draw ([`Globals`],
//!   [`Resource`]): a uniform's value or its bytes, a texture, or a sampler.
//!
//! # Design
//!
//! A value carries its own shape rather than pointing at a type, so the
//! evaluator never has to ask the module what an expression's type is: a vector
//! is as long as its components, a struct has as many members as it was built
//! with. A vector or a matrix holds only `f32` components, which is what every
//! built-in shader computes with; a single value keeps the shape it arrived in,
//! so a signed integer, an unsigned integer and a condition each have their own
//! variant.

// Standard library
use std::fmt;

// External crates
use naga::{Handle, TypeInner};

// Workspace crates
use pill_shader_runtime::Texture2d;

// =============================================================================
// Value
// =============================================================================

/// One value a shader computes with.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A single number.
    Float(f32),
    /// A single signed integer, which only an index or a count holds.
    Int(i32),
    /// A single unsigned integer, which only a count holds.
    Uint(u32),
    /// A condition.
    Bool(bool),
    /// Two, three or four numbers.
    Vector(Vec<f32>),
    /// A matrix, as one vector per column.
    Matrix(Vec<Vec<f32>>),
    /// A struct, as one value per member in declaration order.
    Struct(Vec<Value>),
    /// An array, as one value per element.
    Array(Vec<Value>),
}

impl Value {
    /// The numbers of a scalar or a vector: what an arithmetic operator works
    /// on. Any other shape gives `None`.
    pub fn numbers(&self) -> Option<&[f32]> {
        match self {
            Value::Float(number) => Some(std::slice::from_ref(number)),
            Value::Vector(numbers) => Some(numbers),
            _ => None,
        }
    }

    /// A vector of `count` copies of `number`.
    pub fn splat(count: usize, number: f32) -> Self {
        Value::Vector(vec![number; count])
    }

    /// The shape as words, for a refusal that names what it could not do.
    pub fn shape(&self) -> &'static str {
        match self {
            Value::Float(_) => "a number",
            Value::Int(_) => "a signed integer",
            Value::Uint(_) => "an unsigned integer",
            Value::Bool(_) => "a condition",
            Value::Vector(_) => "a vector",
            Value::Matrix(_) => "a matrix",
            Value::Struct(_) => "a struct",
            Value::Array(_) => "an array",
        }
    }

    /// The single number this value holds, when it holds one.
    pub fn single(&self) -> Option<f32> {
        match self {
            Value::Float(number) => Some(*number),
            Value::Int(number) => Some(*number as f32),
            Value::Uint(number) => Some(*number as f32),
            _ => None,
        }
    }

    /// Returns the same value with `change_number` applied to its number or to
    /// each of a vector's components. Any other shape comes back unchanged.
    pub fn map(&self, change_number: impl Fn(f32) -> f32) -> Self {
        match self {
            Value::Float(number) => Value::Float(change_number(*number)),
            Value::Vector(numbers) => {
                Value::Vector(numbers.iter().copied().map(change_number).collect())
            }
            other => other.clone(),
        }
    }

    /// Whether the value is a condition and what it holds.
    pub fn condition(&self) -> Option<bool> {
        match self {
            Value::Bool(flag) => Some(*flag),
            _ => None,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Float(number) => write!(formatter, "{number}"),
            Value::Int(number) => write!(formatter, "{number}"),
            Value::Uint(number) => write!(formatter, "{number}"),
            Value::Bool(flag) => write!(formatter, "{flag}"),
            Value::Vector(numbers) => write!(formatter, "{numbers:?}"),
            Value::Matrix(columns) => write!(formatter, "{columns:?}"),
            Value::Struct(members) => write!(formatter, "{members:?}"),
            Value::Array(elements) => write!(formatter, "{elements:?}"),
        }
    }
}

/// Returns the zero of `ty`: what a local of that type holds before it is
/// written, and what a zero-value expression gives.
///
/// # Errors
///
/// Returns a description of the shape it cannot build a zero for: a vector
/// whose components are not `f32`, a runtime-sized array, or any type that is
/// not a scalar, vector, matrix, struct or array.
pub fn zero_of(module: &naga::Module, ty: Handle<naga::Type>) -> Result<Value, String> {
    match &module.types[ty].inner {
        TypeInner::Scalar(scalar) => match scalar.kind {
            naga::ScalarKind::Float => Ok(Value::Float(0.0)),
            naga::ScalarKind::Sint => Ok(Value::Int(0)),
            naga::ScalarKind::Uint => Ok(Value::Uint(0)),
            naga::ScalarKind::Bool => Ok(Value::Bool(false)),
            other => Err(format!("a {other:?} scalar")),
        },
        TypeInner::Vector { size, scalar } => {
            let count = vector_size(*size);
            match scalar.kind {
                naga::ScalarKind::Float => Ok(Value::splat(count, 0.0)),
                other => Err(format!("a {other:?} vector")),
            }
        }
        TypeInner::Matrix { columns, rows, .. } => {
            let row_count = vector_size(*rows);
            let column_count = vector_size(*columns);
            Ok(Value::Matrix(vec![vec![0.0; row_count]; column_count]))
        }
        TypeInner::Struct { members, .. } => {
            let mut member_values = Vec::with_capacity(members.len());
            for member in members {
                member_values.push(zero_of(module, member.ty)?);
            }
            Ok(Value::Struct(member_values))
        }
        TypeInner::Array { base, size, .. } => {
            let element_count = match size {
                naga::ArraySize::Constant(count) => count.get() as usize,
                naga::ArraySize::Pending(_) | naga::ArraySize::Dynamic => {
                    return Err("a runtime-sized array".to_string())
                }
            };
            let element_zero = zero_of(module, *base)?;
            Ok(Value::Array(vec![element_zero; element_count]))
        }
        other => Err(format!("a {other:?}")),
    }
}

/// Returns how many components a vector size names.
pub fn vector_size(size: naga::VectorSize) -> usize {
    match size {
        naga::VectorSize::Bi => 2,
        naga::VectorSize::Tri => 3,
        naga::VectorSize::Quad => 4,
    }
}

// =============================================================================
// Resource
// =============================================================================

/// What one of a shader's globals is bound to for a draw.
#[derive(Clone, Copy, Debug)]
pub enum Resource<'a> {
    /// A uniform buffer, as the value its layout describes.
    Value(&'a Value),
    /// A uniform buffer as the bytes the draw bound, read as the type the
    /// shader declares with [`crate::bytes::read`].
    Bytes(&'a [u8]),
    /// A texture a sampled read takes its texels from.
    Texture(Texture2d<'a>),
    /// A sampler. The runtime always samples the nearest texel, so the sampler's
    /// own settings do not change what a read returns.
    Sampler,
}

// =============================================================================
// Globals
// =============================================================================

/// The bindings of one shader's globals, by the name the shader declares.
#[derive(Clone, Debug, Default)]
pub struct Globals<'a> {
    bindings: Vec<(String, Resource<'a>)>,
}

impl<'a> Globals<'a> {
    /// No bindings: a shader that reads no global runs with this.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same bindings with `name` bound to `resource`.
    pub fn with(mut self, name: &str, resource: Resource<'a>) -> Self {
        match self
            .bindings
            .iter_mut()
            .find(|(bound_name, _)| bound_name == name)
        {
            Some(binding) => binding.1 = resource,
            None => self.bindings.push((name.to_string(), resource)),
        }
        self
    }

    /// What `name` is bound to, when it is bound at all.
    pub fn find(&self, name: &str) -> Option<Resource<'a>> {
        self.bindings
            .iter()
            .find(|(bound_name, _)| bound_name == name)
            .map(|(_, resource)| *resource)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A binding is found by the name the shader declares, and a second
    /// binding of the same name replaces the first rather than shadowing it.
    #[test]
    fn a_binding_is_found_by_its_name() {
        let fog_density = Value::Float(0.25);
        let replacement_density = Value::Float(0.5);
        let globals = Globals::new()
            .with("engine_0", Resource::Value(&fog_density))
            .with("engine_0", Resource::Value(&replacement_density));
        let Some(Resource::Value(bound_value)) = globals.find("engine_0") else {
            panic!("the binding is missing");
        };
        assert_eq!(*bound_value, replacement_density);
        assert!(globals.find("camera_0").is_none());
    }

    /// A scalar answers with its one number and a vector with its components,
    /// which is how arithmetic reads them.
    #[test]
    fn a_value_says_what_numbers_it_holds() {
        assert_eq!(Value::Float(2.0).numbers(), Some([2.0].as_slice()));
        assert_eq!(
            Value::Vector(vec![1.0, 2.0]).numbers(),
            Some([1.0, 2.0].as_slice())
        );
        assert_eq!(Value::Struct(Vec::new()).numbers(), None);
        assert_eq!(Value::splat(3, 4.0), Value::Vector(vec![4.0, 4.0, 4.0]));
    }
}
