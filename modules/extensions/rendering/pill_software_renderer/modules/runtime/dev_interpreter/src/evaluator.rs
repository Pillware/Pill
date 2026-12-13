//! The evaluator: one function of a shader, run over its statements.
//!
//! # Responsibilities
//!
//! - Walk the statements and expressions of one function in naga's IR and
//!   compute their values ([`Run`]).
//! - Hold one frame per call, with the arguments, the locals and the value of
//!   each expression already computed ([`Frame`]).
//! - Name the construct the interpreter cannot run, so a shader that needs one
//!   is refused instead of run incorrectly.
//!
//! # Design
//!
//! The walk is a direct reading of the IR: a value expression computes a
//! [`Value`], and a store writes one value into a [`Place`]. A place is a
//! local plus the members and elements that lead into it; a global is only
//! read. Nothing is compiled or cached between calls, because the point of
//! interpreting is to run shader text that was edited a moment ago. The one
//! cache is a function's expressions for the length of one call.
//!
//! A parameter that stands for a uniform or a texture arrives as a pointer to
//! a global. So an argument is either a value or a place, and reading such a
//! parameter reads through its place. Sampling is delegated to the runtime's
//! own [`Texture2d::sample_nearest`], so an interpreted shader and a generated
//! one cannot disagree about how a texel is read.

// External crates
use naga::{BinaryOperator, Expression, Handle, MathFunction, Statement, TypeInner, UnaryOperator};

// Workspace crates
use pill_shader_runtime::Texture2d;

// Current crate
use crate::value::{vector_size, zero_of, Globals, Resource, Value};

// =============================================================================
// Place
// =============================================================================

/// Where a value lives: a local or a global, and the members or elements that
/// lead into it.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    /// The local or the global the way in starts from.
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
    /// A value, which is what a plain parameter receives.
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
    /// Creates the run of `function`, with `arguments` already bound to its
    /// parameters.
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

    /// What to hand a callee for one argument expression: the place it points
    /// at, or else the value it computes.
    fn argument_for(&mut self, handle: Handle<Expression>) -> Result<Argument, String> {
        match self.place_of(handle) {
            Some(place) => Ok(Argument::Place(place)),
            None => Ok(Argument::Value(self.value_of(handle)?)),
        }
    }

    /// Runs the body of the function and answers what it returned.
    ///
    /// # Errors
    ///
    /// Returns an error when a statement or an expression is one the
    /// interpreter does not cover, when a value cannot be read or stored, when
    /// a callee cannot be called, and when the body finishes without returning
    /// a value.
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
                // Expressions are computed when something asks for their
                // value, and this interpreter runs on one thread, so `Emit`
                // and the two barriers have nothing to do here.
                Ok(Flow::Next)
            }
            Statement::Block(block) => self.block(block),
            Statement::Store { pointer, value } => {
                let place = self
                    .place_of(*pointer)
                    .ok_or_else(|| "a store into something that is not a place".to_string())?;
                let stored_value = self.value_of(*value)?;
                self.write(&place, stored_value)?;
                Ok(Flow::Next)
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                let mut handed_arguments = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    handed_arguments.push(self.argument_for(*argument)?);
                }
                let call_value = self.call_function(*function, handed_arguments)?;
                if let Some(handle) = result {
                    self.frame.computed[handle.index()] = Some(call_value);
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
                let returned_value = match value {
                    Some(handle) => self.value_of(*handle)?,
                    None => Value::Float(0.0),
                };
                Ok(Flow::Return(returned_value))
            }
            other => Err(format!(
                "the interpreter does not cover the {} statement",
                construct_name(other)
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
            // A loop body stores into the values the next test reads (a light
            // counter, for example), so every expression is computed again for
            // each pass: clear what earlier passes cached.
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

    fn write(&mut self, place: &Place, stored_value: Value) -> Result<(), String> {
        let Root::Local(index) = place.root else {
            return Err("the interpreter only writes a local".to_string());
        };
        let steps = place.steps.clone();
        let mut path = Vec::with_capacity(steps.len());
        for step in &steps {
            path.push(self.step_index(step)?);
        }
        if path.is_empty() {
            self.frame.locals[index] = Some(stored_value);
            return Ok(());
        }
        let mut target = self.local_for_write(index)?;
        set_element(&mut target, &path, stored_value)?;
        self.frame.locals[index] = Some(target);
        Ok(())
    }

    /// The value a store starts from: what the local already holds, or the zero
    /// of its type when nothing has written it yet. A local written field by
    /// field is built up from its zero.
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
        if let Some(cached_value) = &self.frame.computed[handle.index()] {
            return Ok(cached_value.clone());
        }
        let expression = self.function.expressions[handle].clone();
        let expression_value = self.evaluate_expression(&expression)?;
        self.frame.computed[handle.index()] = Some(expression_value.clone());
        Ok(expression_value)
    }

    /// The value of a constant expression: a `const` the shader declares,
    /// however deeply it is built from literals and other constants.
    ///
    /// A constant's expressions live in the module's own expression list, not
    /// in the list of the function being run, so they are read here rather
    /// than through [`Run::value_of`].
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
                let mut component_values = Vec::with_capacity(components.len());
                for component in components {
                    component_values.push(self.constant_value(component)?);
                }
                compose(&self.module.types[ty].inner, component_values)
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
                construct_name(&other)
            )),
        }
    }

    fn evaluate_expression(&mut self, expression: &Expression) -> Result<Value, String> {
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
                        // The base is a value rather than a place, which is
                        // what a constant array is: compute the value, then
                        // pick the element with the index the shader computed.
                        let base_value = self.value_of(base)?;
                        let position = self.step_index(&step)?;
                        element(&base_value, position)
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
                        let base_value = self.value_of(base)?;
                        let position = self.step_index(&step)?;
                        element(&base_value, position)
                    }
                }
            }
            Expression::Compose { ty, components } => {
                let mut component_values = Vec::with_capacity(components.len());
                for component in components {
                    let component = *component;
                    component_values.push(self.value_of(component)?);
                }
                compose(&self.module.types[*ty].inner, component_values)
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
                construct_name(other)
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
                let other = self.value_of(self.required_argument(arg1, "a dot product")?)?;
                let left = self.numbers_of(&first)?;
                let right = self.numbers_of(&other)?;
                Ok(Value::Float(
                    left.iter().zip(right).map(|(a, b)| a * b).sum(),
                ))
            }
            MathFunction::Distance => {
                let other = self.value_of(self.required_argument(arg1, "a distance")?)?;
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
                let other = self.value_of(self.required_argument(arg1, "a cross product")?)?;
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
                let other = self.value_of(self.required_argument(arg1, "a min or a max")?)?;
                let pick = if fun == MathFunction::Min {
                    f32::min
                } else {
                    f32::max
                };
                zip_two(&first, &other, pick)
            }
            MathFunction::Pow => {
                let other = self.value_of(self.required_argument(arg1, "a power")?)?;
                zip_two(&first, &other, f32::powf)
            }
            MathFunction::Clamp => {
                let low = self.value_of(self.required_argument(arg1, "a clamp")?)?;
                let high = self.value_of(self.required_argument(arg2, "a clamp")?)?;
                let clamped = zip_two(&first, &low, f32::max)?;
                zip_two(&clamped, &high, f32::min)
            }
            MathFunction::Mix => {
                let other = self.value_of(self.required_argument(arg1, "a mix")?)?;
                let weight = self.value_of(self.required_argument(arg2, "a mix")?)?;
                let difference = zip_two(&first, &other, |a, b| b - a)?;
                let scaled = zip_two(&difference, &weight, |d, w| d * w)?;
                zip_two(&first, &scaled, |a, s| a + s)
            }
            MathFunction::Step => {
                let edge = first;
                let value = self.value_of(self.required_argument(arg1, "a step")?)?;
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
                let high = self.value_of(self.required_argument(arg1, "a smooth step")?)?;
                let value = self.value_of(self.required_argument(arg2, "a smooth step")?)?;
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

    fn required_argument(
        &self,
        argument: Option<Handle<Expression>>,
        operation: &str,
    ) -> Result<Handle<Expression>, String> {
        argument.ok_or_else(|| format!("{operation} with a missing argument"))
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
        other => Err(format!("the {} literal", construct_name(&other))),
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

/// Stores `new_value` at `path` inside `target`, stepping down through the
/// members and elements on the way.
fn set_element(target: &mut Value, path: &[usize], new_value: Value) -> Result<(), String> {
    let Some((index, rest)) = path.split_first() else {
        *target = new_value;
        return Ok(());
    };
    match target {
        Value::Vector(numbers) => {
            let count = numbers.len();
            let slot = numbers
                .get_mut(*index)
                .ok_or_else(|| format!("component {index} of a {count}-channel vector"))?;
            *slot = new_value
                .single()
                .ok_or_else(|| format!("{} stored into a component", new_value.shape()))?;
            Ok(())
        }
        Value::Matrix(columns) => {
            let count = columns.len();
            let column = columns
                .get_mut(*index)
                .ok_or_else(|| format!("column {index} of a {count}x matrix"))?;
            match rest.is_empty() {
                true => {
                    let numbers = new_value
                        .numbers()
                        .ok_or_else(|| format!("{} stored into a column", new_value.shape()))?;
                    *column = numbers.to_vec();
                    Ok(())
                }
                false => {
                    let mut column_value = Value::Vector(column.clone());
                    set_element(&mut column_value, rest, new_value)?;
                    if let Value::Vector(numbers) = column_value {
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
            set_element(element, rest, new_value)
        }
        Value::Struct(members) => {
            let count = members.len();
            let member = members
                .get_mut(*index)
                .ok_or_else(|| format!("member {index} of {count} members"))?;
            set_element(member, rest, new_value)
        }
        other => Err(format!("element {index} of {}", other.shape())),
    }
}

/// Builds a value of `type_inner`'s shape from the components a shader
/// composed.
fn compose(type_inner: &TypeInner, component_values: Vec<Value>) -> Result<Value, String> {
    match type_inner {
        TypeInner::Vector { size, .. } => {
            let count = vector_size(*size);
            let mut numbers = Vec::new();
            for component in &component_values {
                numbers.extend_from_slice(
                    component
                        .numbers()
                        .ok_or_else(|| format!("a composed {} in a vector", component.shape()))?,
                );
            }
            // A vector composed of one number, `vec3<f32>(factor)`, repeats that
            // number in every component, which is what the shader text means by
            // it.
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
            let mut columns = Vec::with_capacity(component_values.len());
            for component in &component_values {
                columns.push(
                    component
                        .numbers()
                        .ok_or_else(|| format!("a composed {} in a matrix", component.shape()))?
                        .to_vec(),
                );
            }
            Ok(Value::Matrix(columns))
        }
        TypeInner::Struct { .. } => Ok(Value::Struct(component_values)),
        TypeInner::Array { .. } => Ok(Value::Array(component_values)),
        TypeInner::Scalar(_) => component_values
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
    let (left_numbers, left_vector) = spread(left)?;
    let (right_numbers, right_vector) = spread(right)?;
    let count = left_numbers.len().max(right_numbers.len());
    if left_numbers.len() != count && left_numbers.len() != 1 {
        return Err(format!(
            "arithmetic on {} and {} numbers",
            left_numbers.len(),
            right_numbers.len()
        ));
    }
    if right_numbers.len() != count && right_numbers.len() != 1 {
        return Err(format!(
            "arithmetic on {} and {} numbers",
            left_numbers.len(),
            right_numbers.len()
        ));
    }
    let mut numbers = Vec::with_capacity(count);
    for index in 0..count {
        let a = left_numbers[if left_numbers.len() == 1 { 0 } else { index }];
        let b = right_numbers[if right_numbers.len() == 1 { 0 } else { index }];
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
    let integer_operation = |a: f32, b: f32| match op {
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
    let is_integral = |value: &Value| matches!(value, Value::Int(_) | Value::Uint(_));
    let both_are_counts = matches!(left, Value::Uint(_)) && matches!(right, Value::Uint(_));
    let is_scalar = |value: &Value| {
        matches!(
            value,
            Value::Int(_) | Value::Uint(_) | Value::Float(_) | Value::Bool(_)
        )
    };
    // Step 1: two single numbers. Every comparison ends here, and so does all
    // integer arithmetic.
    if is_scalar(left) && is_scalar(right) {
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
        if both_are_counts || (is_integral(left) && is_integral(right)) {
            let mut answer = integer_operation(a, b)?;
            if !both_are_counts {
                if let Value::Uint(number) = answer {
                    answer = Value::Int(number as i32);
                }
            }
            return Ok(answer);
        }
    }
    // Step 2: every other shape. A matrix times a vector is worked out one
    // column at a time; the rest is done component by component, repeating a
    // single number across a vector.
    match (op, left, right) {
        (BinaryOperator::Multiply, Value::Matrix(columns), right_value) => {
            let weights = right_value
                .numbers()
                .ok_or_else(|| format!("a matrix times {}", right_value.shape()))?;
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

/// The name of a construct, for an error message that says what the
/// interpreter cannot run.
fn construct_name(construct: &impl std::fmt::Debug) -> String {
    let text = format!("{construct:?}");
    // The debug text of a statement or an expression ends at its first space,
    // `{`, `(` or `,`, and the word before it is the variant: `Store {
    // pointer: ... }` is named by `Store`.
    text.split(['{', '(', ',', ' '])
        .next()
        .unwrap_or(&text)
        .trim()
        .to_string()
}
