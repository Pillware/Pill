//! The evaluator: one function of a shader, run over its statements.
//!
//! # Responsibilities
//!
//! - Walk a function's statements and expressions of naga's IR and compute
//!   their values ([`Run`]).
//! - Keep a frame per call: its arguments, its locals and the value of each
//!   expression it has already computed ([`Frame`]).
//! - Name the first construct the interpreter does not cover, so a shader that
//!   outgrows it is refused rather than run wrong.
//!
//! # Design
//!
//! The walk is a direct reading of the IR: a value expression computes a
//! [`Value`], and a store is a [`Place`] - a local or a global and the way into
//! it - written with a value. Nothing is compiled or cached between calls,
//! because the point of interpreting is to run shader text that was edited a
//! moment ago; the only cache is one function's expressions within one call.
//!
//! A callee that takes a uniform or a texture takes a pointer to a global, so
//! an argument is either a value or a place, and reading the parameter reads
//! through the place. Sampling is delegated to the runtime's own
//! [`Texture2d::sample_nearest`], so an interpreted shader and a generated one
//! cannot disagree about how a texel is read.

// External crates
use naga::{BinaryOperator, Expression, Handle, MathFunction, Statement, TypeInner, UnaryOperator};

// Workspace crates
use pill_shader_runtime::Texture2d;

// Current crate
use crate::value::{vector_size, zero_of, Globals, Resource, Value};

// =============================================================================
// Place
// =============================================================================

/// The value a store writes into: a local or a global, then the way into it.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    /// Where the value lives.
    root: Root,
    /// The way in: a member, a column, a component or an element.
    steps: Vec<Step>,
}

/// Where a place starts.
#[derive(Clone, Copy, Debug)]
enum Root {
    /// A local of the frame being run.
    Local(usize),
    /// A global the draw is bound to.
    Global(Handle<naga::GlobalVariable>),
}

/// One way into a value.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The member, column or element at a position the shader text fixes.
    Fixed(u32),
    /// The element at a position another expression computes.
    Computed(Handle<Expression>),
}

// =============================================================================
// Argument
// =============================================================================

/// What a callee was handed for one parameter.
#[derive(Clone, Debug)]
pub(crate) enum Argument {
    /// A value the shader computes with.
    Value(Value),
    /// A place, which is what a pointer parameter receives.
    Place(Place),
}

// =============================================================================
// Frame
// =============================================================================

/// One call's own storage.
#[derive(Debug)]
struct Frame {
    /// The value of each local, once it has been written.
    locals: Vec<Option<Value>>,
    /// What the callee was handed, parameter by parameter.
    arguments: Vec<Argument>,
    /// The value of each expression already computed in this call.
    computed: Vec<Option<Value>>,
}

impl Frame {
    fn new(function: &naga::Function, arguments: Vec<Argument>) -> Self {
        Self {
            locals: vec![None; function.local_variables.len()],
            arguments,
            computed: vec![None; function.expressions.len()],
        }
    }
}

// =============================================================================
// Flow
// =============================================================================

/// Where a statement left the walk.
enum Flow {
    /// Carry on with the next statement.
    Next,
    /// Leave the innermost loop.
    Break,
    /// Start the innermost loop again.
    Continue,
    /// Leave the function with this value.
    Return(Value),
}

// =============================================================================
// Run
// =============================================================================

/// One function being run, over the bindings of one draw.
pub(crate) struct Run<'a> {
    module: &'a naga::Module,
    globals: &'a Globals<'a>,
    function: &'a naga::Function,
    frame: Frame,
}

impl<'a> Run<'a> {
    /// Runs `function` with `arguments` already bound, and answers with what it
    /// returns.
    pub(crate) fn new(
        module: &'a naga::Module,
        globals: &'a Globals<'a>,
        function: &'a naga::Function,
        arguments: Vec<Argument>,
    ) -> Self {
        Self {
            module,
            globals,
            function,
            frame: Frame::new(function, arguments),
        }
    }

    /// The value an argument handed over, for the argument list of a call.
    fn argument(&mut self, handle: Handle<Expression>) -> Result<Argument, String> {
        match self.place_of(handle) {
            Some(place) => Ok(Argument::Place(place)),
            None => Ok(Argument::Value(self.value_of(handle)?)),
        }
    }

    /// Runs the body of the function and answers what it returned.
    pub(crate) fn execute(&mut self) -> Result<Value, String> {
        let body = self.function.body.clone();
        match self.block(&body)? {
            Flow::Return(value) => Ok(value),
            _ => Err(format!(
                "a function of {} statements returned no value",
                body.len()
            )),
        }
    }

    // -------------------------------------------------------------------------
    // Statements
    // -------------------------------------------------------------------------

    fn block(&mut self, block: &naga::Block) -> Result<Flow, String> {
        for statement in block {
            match self.statement(statement)? {
                Flow::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Next)
    }

    fn statement(&mut self, statement: &Statement) -> Result<Flow, String> {
        match statement {
            Statement::Emit(_) | Statement::ControlBarrier(_) | Statement::MemoryBarrier(_) => {
                Ok(Flow::Next)
            }
            Statement::Block(block) => self.block(block),
            Statement::Store { pointer, value } => {
                let place = self
                    .place_of(*pointer)
                    .ok_or_else(|| "a store into something that is not a place".to_string())?;
                let value = self.value_of(*value)?;
                self.write(&place, value)?;
                Ok(Flow::Next)
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                let mut handed = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    handed.push(self.argument(*argument)?);
                }
                let value = self.call_function(*function, handed)?;
                if let Some(handle) = result {
                    self.frame.computed[handle.index()] = Some(value);
                }
                Ok(Flow::Next)
            }
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                let condition = self
                    .value_of(*condition)?
                    .condition()
                    .ok_or_else(|| "an if whose condition is not one condition".to_string())?;
                if condition {
                    self.block(accept)
                } else {
                    self.block(reject)
                }
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => self.run_loop(body, continuing, *break_if),
            Statement::Break => Ok(Flow::Break),
            Statement::Continue => Ok(Flow::Continue),
            Statement::Return { value } => {
                let value = match value {
                    Some(handle) => self.value_of(*handle)?,
                    None => Value::Float(0.0),
                };
                Ok(Flow::Return(value))
            }
            other => Err(format!(
                "the interpreter does not cover the {} statement",
                named(other)
            )),
        }
    }

    fn run_loop(
        &mut self,
        body: &naga::Block,
        continuing: &naga::Block,
        break_if: Option<Handle<Expression>>,
    ) -> Result<Flow, String> {
        loop {
            // A loop body stores into the values its next test reads - the
            // light counter, for one - so no expression computed in an earlier
            // iteration may be handed back for this one.
            self.frame.computed.iter_mut().for_each(|slot| *slot = None);
            match self.block(body)? {
                Flow::Break => return Ok(Flow::Next),
                Flow::Return(value) => return Ok(Flow::Return(value)),
                Flow::Next | Flow::Continue => {}
            }
            match self.block(continuing)? {
                Flow::Break => return Ok(Flow::Next),
                Flow::Return(value) => return Ok(Flow::Return(value)),
                Flow::Next | Flow::Continue => {}
            }
            if let Some(condition) = break_if {
                if self.value_of(condition)?.condition() == Some(true) {
                    return Ok(Flow::Next);
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Calls
    // -------------------------------------------------------------------------

    fn call_function(
        &self,
        handle: Handle<naga::Function>,
        arguments: Vec<Argument>,
    ) -> Result<Value, String> {
        let function = &self.module.functions[handle];
        let name = function.name.as_deref().unwrap_or("a helper");
        if arguments.len() != function.arguments.len() {
            return Err(format!(
                "{name} is called with {} arguments but takes {}",
                arguments.len(),
                function.arguments.len()
            ));
        }
        let mut run = Run::new(self.module, self.globals, function, arguments);
        run.execute().map_err(|error| format!("in {name}: {error}"))
    }

    // -------------------------------------------------------------------------
    // Places
    // -------------------------------------------------------------------------

    /// The place an expression points at, when it points at one.
    fn place_of(&self, handle: Handle<Expression>) -> Option<Place> {
        let mut expression = handle;
        let mut steps = Vec::new();
        loop {
            match &self.function.expressions[expression] {
                Expression::LocalVariable(local) => {
                    return Some(Place {
                        root: Root::Local(local.index()),
                        steps,
                    })
                }
                Expression::GlobalVariable(global) => {
                    return Some(Place {
                        root: Root::Global(*global),
                        steps,
                    })
                }
                Expression::FunctionArgument(index) => {
                    match self.frame.arguments.get(*index as usize) {
                        Some(Argument::Place(place)) => {
                            let mut place = place.clone();
                            place.steps.extend(steps);
                            return Some(place);
                        }
                        _ => return None,
                    }
                }
                Expression::AccessIndex { base, index } => {
                    steps.insert(0, Step::Fixed(*index));
                    expression = *base;
                }
                Expression::Access { base, index } => {
                    steps.insert(0, Step::Computed(*index));
                    expression = *base;
                }
                _ => return None,
            }
        }
    }

    fn read(&mut self, place: &Place) -> Result<Value, String> {
        let mut value = match place.root {
            Root::Local(index) => self.local(index)?,
            Root::Global(handle) => self.global(handle)?,
        };
        let steps = place.steps.clone();
        for step in &steps {
            let index = self.step_index(step)?;
            value = element(&value, index)?;
        }
        Ok(value)
    }

    fn write(&mut self, place: &Place, value: Value) -> Result<(), String> {
        let Root::Local(index) = place.root else {
            return Err("the interpreter only writes a local".to_string());
        };
        let steps = place.steps.clone();
        let mut path = Vec::with_capacity(steps.len());
        for step in &steps {
            path.push(self.step_index(step)?);
        }
        if path.is_empty() {
            self.frame.locals[index] = Some(value);
            return Ok(());
        }
        let mut target = self.local_for_write(index)?;
        set_element(&mut target, &path, value)?;
        self.frame.locals[index] = Some(target);
        Ok(())
    }

    /// The value a store starts from: what the local holds, or the zero of its
    /// type when the store is the first thing that reaches it - a local written
    /// field by field is built up from its zero.
    fn local_for_write(&mut self, index: usize) -> Result<Value, String> {
        if let Some(Some(value)) = self.frame.locals.get(index) {
            return Ok(value.clone());
        }
        let ty = self
            .function
            .local_variables
            .iter()
            .find(|(handle, _)| handle.index() == index)
            .map(|(_, variable)| variable.ty);
        match ty {
            Some(ty) => zero_of(self.module, ty),
            None => Err(format!("local {index} this function does not declare")),
        }
    }

    fn step_index(&mut self, step: &Step) -> Result<usize, String> {
        match step {
            Step::Fixed(index) => Ok(*index as usize),
            Step::Computed(handle) => {
                let number = self
                    .value_of(*handle)?
                    .single()
                    .ok_or_else(|| "an element index that is not a number".to_string())?;
                Ok(number as usize)
            }
        }
    }

    fn local(&mut self, index: usize) -> Result<Value, String> {
        if let Some(Some(value)) = self.frame.locals.get(index) {
            return Ok(value.clone());
        }
        let init = self
            .function
            .local_variables
            .iter()
            .find(|(handle, _)| handle.index() == index)
            .and_then(|(_, variable)| variable.init);
        let Some(init) = init else {
            return Err(format!("local {index} is read before it is written"));
        };
        let value = self.value_of(init)?;
        if let Some(slot) = self.frame.locals.get_mut(index) {
            *slot = Some(value.clone());
        }
        Ok(value)
    }

    fn global(&mut self, handle: Handle<naga::GlobalVariable>) -> Result<Value, String> {
        let name = self.module.global_variables[handle]
            .name
            .clone()
            .ok_or_else(|| "a global with no name".to_string())?;
        match self.globals.find(&name) {
            Some(Resource::Value(value)) => Ok(value.clone()),
            Some(Resource::Bytes(bytes)) => {
                let ty = self.module.global_variables[handle].ty;
                crate::bytes::read(self.module, ty, bytes)
                    .map_err(|error| format!("{name} holds {error}"))
            }
            Some(other) => Err(format!("{name} is bound to {other:?}, not to a value")),
            None => Err(format!("{name} is not bound for this draw")),
        }
    }

    fn texture(&mut self, handle: Handle<Expression>) -> Result<Texture2d<'a>, String> {
        let place = self
            .place_of(handle)
            .ok_or_else(|| "a sampled image that is not a global".to_string())?;
        let Root::Global(global) = place.root else {
            return Err("a sampled image that is not a global".to_string());
        };
        let name = self.module.global_variables[global]
            .name
            .clone()
            .ok_or_else(|| "a texture global with no name".to_string())?;
        match self.globals.find(&name) {
            Some(Resource::Texture(texture)) => Ok(texture),
            Some(other) => Err(format!("{name} is bound to {other:?}, not to a texture")),
            None => Err(format!("{name} is not bound for this draw")),
        }
    }

    // -------------------------------------------------------------------------
    // Expressions
    // -------------------------------------------------------------------------

    fn value_of(&mut self, handle: Handle<Expression>) -> Result<Value, String> {
        if let Some(value) = &self.frame.computed[handle.index()] {
            return Ok(value.clone());
        }
        let expression = self.function.expressions[handle].clone();
        let value = self.expression(&expression)?;
        self.frame.computed[handle.index()] = Some(value.clone());
        Ok(value)
    }

    /// The value of an expression that describes a constant: a `const` the
    /// shader declares, however deeply it is built from literals and other
    /// constants.
    ///
    /// A constant's expressions live in the module's own arena rather than in
    /// the running function's, so they are walked here instead of through
    /// [`Run::value_of`].
    fn constant_value(&mut self, handle: Handle<Expression>) -> Result<Value, String> {
        let expression = self.module.global_expressions[handle].clone();
        match expression {
            Expression::Literal(literal) => literal_value(literal),
            Expression::ZeroValue(ty) => zero_of(self.module, ty),
            Expression::Constant(constant) => {
                let init = self.module.constants[constant].init;
                self.constant_value(init)
            }
            Expression::Compose { ty, components } => {
                let mut values = Vec::with_capacity(components.len());
                for component in components {
                    values.push(self.constant_value(component)?);
                }
                compose(&self.module.types[ty].inner, values)
            }
            Expression::Splat { size, value } => {
                let size = vector_size(size);
                let number = self
                    .constant_value(value)?
                    .single()
                    .ok_or_else(|| "a splat of something that is not a number".to_string())?;
                Ok(Value::splat(size, number))
            }
            Expression::AccessIndex { base, index } => {
                let value = self.constant_value(base)?;
                element(&value, index as usize)
            }
            Expression::Access { base, index } => {
                let position = self
                    .constant_value(index)?
                    .single()
                    .ok_or_else(|| "an element index that is not a number".to_string())?;
                let value = self.constant_value(base)?;
                element(&value, position as usize)
            }
            other => Err(format!(
                "the interpreter does not cover the {} expression in a constant",
                named(&other)
            )),
        }
    }

    fn expression(&mut self, expression: &Expression) -> Result<Value, String> {
        match expression {
            Expression::Literal(literal) => literal_value(*literal),
            Expression::ZeroValue(ty) => zero_of(self.module, *ty),
            Expression::Constant(constant) => {
                let init = self.module.constants[*constant].init;
                self.constant_value(init)
            }
            Expression::FunctionArgument(index) => {
                match self.frame.arguments.get(*index as usize) {
                    Some(Argument::Value(value)) => Ok(value.clone()),
                    Some(Argument::Place(place)) => {
                        let place = place.clone();
                        self.read(&place)
                    }
                    None => Err(format!("argument {index} the function does not take")),
                }
            }
            Expression::Load { pointer } => {
                let pointer = *pointer;
                let place = self
                    .place_of(pointer)
                    .ok_or_else(|| "a load through something that is not a place".to_string())?;
                self.read(&place)
            }
            Expression::Access { base, index } => {
                let index = *index;
                let base = *base;
                let step = Step::Computed(index);
                match self.place_of(base) {
                    Some(mut place) => {
                        place.steps.push(step);
                        self.read(&place)
                    }
                    None => {
                        // A constant array is a value, not a place: the shader
                        // text indexes it by a band or a count it computed.
                        let value = self.value_of(base)?;
                        let position = self.step_index(&step)?;
                        element(&value, position)
                    }
                }
            }
            Expression::AccessIndex { base, index } => {
                let base = *base;
                let step = Step::Fixed(*index);
                match self.place_of(base) {
                    Some(mut place) => {
                        place.steps.push(step);
                        self.read(&place)
                    }
                    None => {
                        let value = self.value_of(base)?;
                        let position = self.step_index(&step)?;
                        element(&value, position)
                    }
                }
            }
            Expression::Compose { ty, components } => {
                let mut values = Vec::with_capacity(components.len());
                for component in components {
                    let component = *component;
                    values.push(self.value_of(component)?);
                }
                compose(&self.module.types[*ty].inner, values)
            }
            Expression::Splat { size, value } => {
                let size = vector_size(*size);
                let value = *value;
                let number = self
                    .value_of(value)?
                    .single()
                    .ok_or_else(|| "a splat of something that is not a number".to_string())?;
                Ok(Value::splat(size, number))
            }
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let size = vector_size(*size);
                let vector = *vector;
                let source = self.value_of(vector)?;
                let numbers = source
                    .numbers()
                    .ok_or_else(|| "a swizzle of something that is not a vector".to_string())?
                    .to_vec();
                let mut picked = Vec::with_capacity(size);
                for component in pattern.iter().take(size) {
                    let index = match component {
                        naga::SwizzleComponent::X => 0,
                        naga::SwizzleComponent::Y => 1,
                        naga::SwizzleComponent::Z => 2,
                        naga::SwizzleComponent::W => 3,
                    };
                    picked.push(*numbers.get(index).ok_or_else(|| {
                        format!("channel {index} of a {}-channel vector", numbers.len())
                    })?);
                }
                Ok(Value::Vector(picked))
            }
            Expression::Unary { op, expr } => {
                let expr = *expr;
                let value = self.value_of(expr)?;
                match op {
                    UnaryOperator::Negate => match value.numbers() {
                        Some(_) => Ok(value.map(|number| -number)),
                        None => Err(format!("a negation of {}", value.shape())),
                    },
                    UnaryOperator::LogicalNot => value
                        .condition()
                        .map(|flag| Value::Bool(!flag))
                        .ok_or_else(|| format!("a negation of {}", value.shape())),
                    UnaryOperator::BitwiseNot => {
                        Err("a bitwise complement, which no shader here writes".to_string())
                    }
                }
            }
            Expression::Binary { op, left, right } => {
                let (left, right) = (*left, *right);
                let left = self.value_of(left)?;
                let right = self.value_of(right)?;
                arithmetic(*op, &left, &right)
            }
            Expression::Select {
                condition,
                accept,
                reject,
            } => {
                let (condition, accept, reject) = (*condition, *accept, *reject);
                let condition = self
                    .value_of(condition)?
                    .condition()
                    .ok_or_else(|| "a select whose condition is not one condition".to_string())?;
                if condition {
                    self.value_of(accept)
                } else {
                    self.value_of(reject)
                }
            }
            Expression::Relational { fun, argument } => {
                let argument = *argument;
                let value = self.value_of(argument)?;
                let numbers = value
                    .numbers()
                    .ok_or_else(|| format!("a relational test of {}", value.shape()))?
                    .to_vec();
                match fun {
                    naga::RelationalFunction::All => {
                        Ok(Value::Bool(numbers.iter().all(|n| *n != 0.0)))
                    }
                    naga::RelationalFunction::Any => {
                        Ok(Value::Bool(numbers.iter().any(|n| *n != 0.0)))
                    }
                    other => Err(format!("the relational test {other:?}")),
                }
            }
            Expression::As { expr, kind, .. } => {
                let expr = *expr;
                let value = self.value_of(expr)?;
                let numbers = self.numbers_of(&value)?;
                let converted = match kind {
                    naga::ScalarKind::Float => numbers,
                    naga::ScalarKind::Sint => numbers.iter().map(|n| *n as i32 as f32).collect(),
                    naga::ScalarKind::Uint => numbers.iter().map(|n| *n as u32 as f32).collect(),
                    other => return Err(format!("a cast to a {other:?}")),
                };
                Ok(match converted.len() {
                    1 => Value::Float(converted[0]),
                    _ => Value::Vector(converted),
                })
            }
            Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                arg3,
            } => {
                let (arg, arg1, arg2, arg3) = (*arg, *arg1, *arg2, *arg3);
                self.math(*fun, arg, arg1, arg2, arg3)
            }
            Expression::ImageSample {
                image, coordinate, ..
            } => {
                let (image, coordinate) = (*image, *coordinate);
                let texture = self.texture(image)?;
                let coordinate = self.value_of(coordinate)?;
                let numbers = coordinate
                    .numbers()
                    .ok_or_else(|| "a sample at something that is not a coordinate".to_string())?;
                if numbers.len() < 2 {
                    return Err(format!("a sample at {} numbers", numbers.len()));
                }
                let texel =
                    texture.sample_nearest(pill_shader_runtime::Vec2::new(numbers[0], numbers[1]));
                Ok(Value::Vector(vec![texel.x, texel.y, texel.z, texel.w]))
            }
            other => Err(format!(
                "the interpreter does not cover the {} expression",
                named(other)
            )),
        }
    }

    fn math(
        &mut self,
        fun: MathFunction,
        arg: Handle<Expression>,
        arg1: Option<Handle<Expression>>,
        arg2: Option<Handle<Expression>>,
        _arg3: Option<Handle<Expression>>,
    ) -> Result<Value, String> {
        let first = self.value_of(arg)?;
        match fun {
            MathFunction::Exp => Ok(first.map(f32::exp)),
            MathFunction::Exp2 => Ok(first.map(f32::exp2)),
            MathFunction::Log => Ok(first.map(f32::ln)),
            MathFunction::Log2 => Ok(first.map(f32::log2)),
            MathFunction::Sqrt => Ok(first.map(f32::sqrt)),
            MathFunction::InverseSqrt => Ok(first.map(|number| 1.0 / number.sqrt())),
            MathFunction::Abs => Ok(first.map(f32::abs)),
            MathFunction::Floor => Ok(first.map(f32::floor)),
            MathFunction::Ceil => Ok(first.map(f32::ceil)),
            MathFunction::Fract => Ok(first.map(|number| number - number.floor())),
            MathFunction::Round => Ok(first.map(f32::round)),
            MathFunction::Trunc => Ok(first.map(f32::trunc)),
            MathFunction::Sign => Ok(first.map(f32::signum)),
            MathFunction::Saturate => Ok(first.map(|number| number.clamp(0.0, 1.0))),
            MathFunction::Length => {
                let numbers = self.numbers_of(&first)?;
                Ok(Value::Float(
                    numbers.iter().map(|n| n * n).sum::<f32>().sqrt(),
                ))
            }
            MathFunction::Normalize => {
                let numbers = self.numbers_of(&first)?;
                let length = numbers.iter().map(|n| n * n).sum::<f32>().sqrt();
                if length == 0.0 {
                    return Ok(first);
                }
                Ok(Value::Vector(
                    numbers.iter().map(|n| n / length).collect::<Vec<f32>>(),
                ))
            }
            MathFunction::Dot => {
                let other = self.value_of(self.required(arg1, "a dot product")?)?;
                let left = self.numbers_of(&first)?;
                let right = self.numbers_of(&other)?;
                Ok(Value::Float(
                    left.iter().zip(right).map(|(a, b)| a * b).sum(),
                ))
            }
            MathFunction::Distance => {
                let other = self.value_of(self.required(arg1, "a distance")?)?;
                let left = self.numbers_of(&first)?;
                let right = self.numbers_of(&other)?;
                Ok(Value::Float(
                    left.iter()
                        .zip(right)
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum::<f32>()
                        .sqrt(),
                ))
            }
            MathFunction::Cross => {
                let other = self.value_of(self.required(arg1, "a cross product")?)?;
                let left = self.numbers_of(&first)?;
                let right = self.numbers_of(&other)?;
                if left.len() != 3 || right.len() != 3 {
                    return Err(
                        "a cross product of two vectors that are not three long".to_string()
                    );
                }
                Ok(Value::Vector(vec![
                    left[1] * right[2] - left[2] * right[1],
                    left[2] * right[0] - left[0] * right[2],
                    left[0] * right[1] - left[1] * right[0],
                ]))
            }
            MathFunction::Min | MathFunction::Max => {
                let other = self.value_of(self.required(arg1, "a min or a max")?)?;
                let pick = if fun == MathFunction::Min {
                    f32::min
                } else {
                    f32::max
                };
                zip_two(&first, &other, pick)
            }
            MathFunction::Pow => {
                let other = self.value_of(self.required(arg1, "a power")?)?;
                zip_two(&first, &other, f32::powf)
            }
            MathFunction::Clamp => {
                let low = self.value_of(self.required(arg1, "a clamp")?)?;
                let high = self.value_of(self.required(arg2, "a clamp")?)?;
                let clamped = zip_two(&first, &low, f32::max)?;
                zip_two(&clamped, &high, f32::min)
            }
            MathFunction::Mix => {
                let other = self.value_of(self.required(arg1, "a mix")?)?;
                let weight = self.value_of(self.required(arg2, "a mix")?)?;
                let difference = zip_two(&first, &other, |a, b| b - a)?;
                let scaled = zip_two(&difference, &weight, |d, w| d * w)?;
                zip_two(&first, &scaled, |a, s| a + s)
            }
            MathFunction::Step => {
                let edge = first;
                let value = self.value_of(self.required(arg1, "a step")?)?;
                zip_two(
                    &edge,
                    &value,
                    |edge, value| {
                        if value < edge {
                            0.0
                        } else {
                            1.0
                        }
                    },
                )
            }
            MathFunction::SmoothStep => {
                let low = first;
                let high = self.value_of(self.required(arg1, "a smooth step")?)?;
                let value = self.value_of(self.required(arg2, "a smooth step")?)?;
                let span = zip_two(&high, &low, |high, low| high - low)?;
                let position = zip_two(&value, &low, |value, low| value - low)?;
                let ratio = zip_two(&position, &span, |position, span| {
                    if span == 0.0 {
                        0.0
                    } else {
                        (position / span).clamp(0.0, 1.0)
                    }
                })?;
                zip_two(&ratio, &ratio, |ratio, _| {
                    ratio * ratio * (3.0 - 2.0 * ratio)
                })
            }
            other => Err(format!("the function {other:?}")),
        }
    }

    fn numbers_of(&self, value: &Value) -> Result<Vec<f32>, String> {
        value
            .numbers()
            .map(<[f32]>::to_vec)
            .ok_or_else(|| format!("a numeric function of {}", value.shape()))
    }

    fn required(
        &self,
        argument: Option<Handle<Expression>>,
        what: &str,
    ) -> Result<Handle<Expression>, String> {
        argument.ok_or_else(|| format!("{what} with a missing argument"))
    }
}

// =============================================================================
// Values
// =============================================================================

fn literal_value(literal: naga::Literal) -> Result<Value, String> {
    match literal {
        naga::Literal::F32(number) => Ok(Value::Float(number)),
        naga::Literal::I32(number) => Ok(Value::Int(number)),
        naga::Literal::U32(number) => Ok(Value::Uint(number)),
        naga::Literal::Bool(flag) => Ok(Value::Bool(flag)),
        other => Err(format!("the {} literal", named(&other))),
    }
}

/// The value at `index` of a value that holds several.
fn element(value: &Value, index: usize) -> Result<Value, String> {
    match value {
        Value::Vector(numbers) => numbers
            .get(index)
            .map(|number| Value::Float(*number))
            .ok_or_else(|| format!("component {index} of a {}-channel vector", numbers.len())),
        Value::Matrix(columns) => columns
            .get(index)
            .map(|column| Value::Vector(column.clone()))
            .ok_or_else(|| format!("column {index} of a {}x matrix", columns.len())),
        Value::Array(elements) => elements
            .get(index)
            .cloned()
            .ok_or_else(|| format!("element {index} of {} elements", elements.len())),
        Value::Struct(members) => members
            .get(index)
            .cloned()
            .ok_or_else(|| format!("member {index} of {} members", members.len())),
        other => Err(format!("element {index} of {}", other.shape())),
    }
}

/// Stores `new` at `path` inside `target`.
fn set_element(target: &mut Value, path: &[usize], new: Value) -> Result<(), String> {
    let Some((index, rest)) = path.split_first() else {
        *target = new;
        return Ok(());
    };
    match target {
        Value::Vector(numbers) => {
            let count = numbers.len();
            let slot = numbers
                .get_mut(*index)
                .ok_or_else(|| format!("component {index} of a {count}-channel vector"))?;
            *slot = new
                .single()
                .ok_or_else(|| format!("{} stored into a component", new.shape()))?;
            Ok(())
        }
        Value::Matrix(columns) => {
            let count = columns.len();
            let column = columns
                .get_mut(*index)
                .ok_or_else(|| format!("column {index} of a {count}x matrix"))?;
            match rest.is_empty() {
                true => {
                    let numbers = new
                        .numbers()
                        .ok_or_else(|| format!("{} stored into a column", new.shape()))?;
                    *column = numbers.to_vec();
                    Ok(())
                }
                false => {
                    let mut value = Value::Vector(column.clone());
                    set_element(&mut value, rest, new)?;
                    if let Value::Vector(numbers) = value {
                        *column = numbers;
                    }
                    Ok(())
                }
            }
        }
        Value::Array(elements) => {
            let count = elements.len();
            let element = elements
                .get_mut(*index)
                .ok_or_else(|| format!("element {index} of {count} elements"))?;
            set_element(element, rest, new)
        }
        Value::Struct(members) => {
            let count = members.len();
            let member = members
                .get_mut(*index)
                .ok_or_else(|| format!("member {index} of {count} members"))?;
            set_element(member, rest, new)
        }
        other => Err(format!("element {index} of {}", other.shape())),
    }
}

/// Builds a value of `inner`'s shape from the components a shader composed.
fn compose(inner: &TypeInner, values: Vec<Value>) -> Result<Value, String> {
    match inner {
        TypeInner::Vector { size, .. } => {
            let count = vector_size(*size);
            let mut numbers = Vec::new();
            for value in &values {
                numbers.extend_from_slice(
                    value
                        .numbers()
                        .ok_or_else(|| format!("a composed {} in a vector", value.shape()))?,
                );
            }
            // A vector built from one scalar - `vec3<f32>(factor)` - repeats it,
            // which is what WGSL means by composing a shorter value.
            if numbers.len() == 1 && count > 1 {
                numbers = vec![numbers[0]; count];
            }
            if numbers.len() != count {
                return Err(format!(
                    "a {}-channel vector composed of {} numbers",
                    count,
                    numbers.len()
                ));
            }
            Ok(Value::Vector(numbers))
        }
        TypeInner::Matrix { .. } => {
            let mut columns = Vec::with_capacity(values.len());
            for value in &values {
                columns.push(
                    value
                        .numbers()
                        .ok_or_else(|| format!("a composed {} in a matrix", value.shape()))?
                        .to_vec(),
                );
            }
            Ok(Value::Matrix(columns))
        }
        TypeInner::Struct { .. } => Ok(Value::Struct(values)),
        TypeInner::Array { .. } => Ok(Value::Array(values)),
        TypeInner::Scalar(_) => values
            .into_iter()
            .next()
            .ok_or_else(|| "a scalar composed of nothing".to_string()),
        other => Err(format!("a composed {other:?}")),
    }
}

/// The numbers of a value, and whether they came from a vector.
fn spread(value: &Value) -> Result<(Vec<f32>, bool), String> {
    let numbers = value
        .numbers()
        .ok_or_else(|| format!("arithmetic on {}", value.shape()))?
        .to_vec();
    Ok((numbers, matches!(value, Value::Vector(_))))
}

/// Applies `change` to two values component by component, repeating a single
/// number across a vector.
fn zip_two(left: &Value, right: &Value, change: impl Fn(f32, f32) -> f32) -> Result<Value, String> {
    let (left, left_vector) = spread(left)?;
    let (right, right_vector) = spread(right)?;
    let count = left.len().max(right.len());
    if left.len() != count && left.len() != 1 {
        return Err(format!(
            "arithmetic on {} and {} numbers",
            left.len(),
            right.len()
        ));
    }
    if right.len() != count && right.len() != 1 {
        return Err(format!(
            "arithmetic on {} and {} numbers",
            left.len(),
            right.len()
        ));
    }
    let mut numbers = Vec::with_capacity(count);
    for index in 0..count {
        let a = left[if left.len() == 1 { 0 } else { index }];
        let b = right[if right.len() == 1 { 0 } else { index }];
        numbers.push(change(a, b));
    }
    Ok(match left_vector || right_vector {
        true => Value::Vector(numbers),
        false => Value::Float(numbers[0]),
    })
}

/// One binary operator over two values.
fn arithmetic(op: BinaryOperator, left: &Value, right: &Value) -> Result<Value, String> {
    let comparison = |a: f32, b: f32| match op {
        BinaryOperator::Equal => Ok(Value::Bool(a == b)),
        BinaryOperator::NotEqual => Ok(Value::Bool(a != b)),
        BinaryOperator::Less => Ok(Value::Bool(a < b)),
        BinaryOperator::LessEqual => Ok(Value::Bool(a <= b)),
        BinaryOperator::Greater => Ok(Value::Bool(a > b)),
        BinaryOperator::GreaterEqual => Ok(Value::Bool(a >= b)),
        other => Err(format!(
            "the {other:?} operator on {} and {}",
            left.shape(),
            right.shape()
        )),
    };
    let integral = |a: f32, b: f32| match op {
        BinaryOperator::Add => Ok(Value::Uint((a + b) as u32)),
        BinaryOperator::Subtract => Ok(Value::Uint((a - b) as u32)),
        BinaryOperator::Multiply => Ok(Value::Uint((a * b) as u32)),
        BinaryOperator::Divide => Ok(Value::Uint((a / b) as u32)),
        BinaryOperator::Modulo => Ok(Value::Uint((a % b) as u32)),
        other => Err(format!(
            "the {other:?} operator on {} and {}",
            left.shape(),
            right.shape()
        )),
    };
    let integral_of = |value: &Value| matches!(value, Value::Int(_) | Value::Uint(_));
    let both_counts = matches!(left, Value::Uint(_)) && matches!(right, Value::Uint(_));
    let whole = |value: &Value| {
        matches!(
            value,
            Value::Int(_) | Value::Uint(_) | Value::Float(_) | Value::Bool(_)
        )
    };
    if whole(left) && whole(right) {
        let a = left
            .single()
            .ok_or_else(|| format!("the {op:?} operator on a condition"))?;
        let b = right
            .single()
            .ok_or_else(|| format!("the {op:?} operator on a condition"))?;
        if matches!(
            op,
            BinaryOperator::Equal
                | BinaryOperator::NotEqual
                | BinaryOperator::Less
                | BinaryOperator::LessEqual
                | BinaryOperator::Greater
                | BinaryOperator::GreaterEqual
        ) {
            return comparison(a, b);
        }
        if both_counts || (integral_of(left) && integral_of(right)) {
            let mut answer = integral(a, b)?;
            if !both_counts {
                if let Value::Uint(number) = answer {
                    answer = Value::Int(number as i32);
                }
            }
            return Ok(answer);
        }
    }
    match (op, left, right) {
        (BinaryOperator::Multiply, Value::Matrix(columns), value) => {
            let weights = value
                .numbers()
                .ok_or_else(|| format!("a matrix times {}", value.shape()))?;
            if weights.len() != columns.len() {
                return Err(format!(
                    "a matrix of {} columns times {} numbers",
                    columns.len(),
                    weights.len()
                ));
            }
            let rows = columns.first().map(Vec::len).unwrap_or(0);
            let mut product = vec![0.0; rows];
            for (column, weight) in columns.iter().zip(weights) {
                for (slot, number) in product.iter_mut().zip(column) {
                    *slot += number * weight;
                }
            }
            Ok(Value::Vector(product))
        }
        (BinaryOperator::Add, left, right) => zip_two(left, right, |a, b| a + b),
        (BinaryOperator::Subtract, left, right) => zip_two(left, right, |a, b| a - b),
        (BinaryOperator::Multiply, left, right) => zip_two(left, right, |a, b| a * b),
        (BinaryOperator::Divide, left, right) => zip_two(left, right, |a, b| a / b),
        (BinaryOperator::Modulo, left, right) => zip_two(left, right, |a, b| a % b),
        (other, left, right) => Err(format!(
            "the {other:?} operator on {} and {}",
            left.shape(),
            right.shape()
        )),
    }
}

/// The name of a construct, for a refusal that names what it could not run.
fn named(construct: &impl std::fmt::Debug) -> String {
    let text = format!("{construct:?}");
    // A statement or expression's own text ends at its first `{`, `(` or `,`:
    // `Store { pointer: ... }` is named by its variant.
    text.split(['{', '(', ',', ' '])
        .next()
        .unwrap_or(&text)
        .trim()
        .to_string()
}
