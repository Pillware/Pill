//! The systems, resources and assets an artifact declares, as opposed to the
//! ones it registers by hand.
//!
//! # Responsibilities
//!
//! - Declare the descriptor types the `#[system]` attribute, the `#[script]`
//!   attribute and the `#[derive(PillResource)]`/`#[derive(PillAsset)]`
//!   derives submit into [`inventory`], and the collections themselves.
//! - Turn those collections into registered systems, registered scripts,
//!   declared resources and declared asset types at the artifact's entry
//!   point, in a deterministic order.
//! - Refuse an artifact that declares one type name twice within a kind
//!   ([`check_declared_names_unique`]), because a stored name is
//!   `<crate>::<Type>` and two types of one name would share one identity.
//!
//! # Design
//!
//! This is the shape [`component_registry`](crate::component_registry) gives
//! components, applied to systems, resources and assets. A macro submits one
//! descriptor per declaration into a collection that belongs to the artifact's
//! own image, and the entry point walks that collection once per generation.
//!
//! A hot reload keeps the retired images mapped so pointers into them stay
//! valid, and each generation's declarations stay with its own image. The
//! entry point registers only the declarations its image submitted. The
//! [`DeclarationBaseline`] taken before that image was loaded tells them from
//! the rest. A new generation therefore registers its own declarations and
//! never the retired generation's. A static build and a test binary have no
//! baseline and register every declaration the process holds.
//!
//! `inventory` order is link order, not source order, so it cannot decide
//! which order conflicting systems run in. The system descriptor therefore
//! carries an explicit order key, the phase, and a name that breaks ties, so
//! the schedule a project gets is the schedule its declarations describe.
//! Resources and asset types have no execution order; they are declared sorted
//! by type name, so every build makes their claims in the same order.
//!
//! # Refused declarations
//!
//! The attribute refuses an argument it cannot honour, and names the ones it
//! accepts. An unknown phase spelling is refused that way rather than guessed:
//!
//! ```compile_fail
//! use pill_engine::*;
//!
//! #[system(name = "bad_phase", run_phase = "pre_frame")]
//! fn bad_phase() {}
//! ```
//!
//! A script component carries its declaration in `#[script]`, so leaving the
//! attribute out is a compile error that names the missing declaration rather
//! than a script the engine silently never runs:
//!
//! ```compile_fail
//! use pill_engine::*;
//!
//! #[derive(Debug)]
//! struct NoDeclaration;
//!
//! impl Component for NoDeclaration {}
//!
//! impl ScriptComponent for NoDeclaration {}
//! ```
//!
//! The attribute reads lifecycle methods out of a `ScriptComponent` block, so a
//! block that implements something else is refused instead of registering
//! nothing:
//!
//! ```compile_fail
//! use pill_engine::*;
//!
//! #[derive(Debug)]
//! struct NotAScript;
//!
//! #[script]
//! impl Component for NotAScript {}
//! ```

// Standard library
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

// Current crate
use crate::component_registry::{ComponentFieldDescriptor, PillComponentDescriptor};
use crate::{Engine, RunPhase, World};

// =============================================================================
// Declaration Baseline
// =============================================================================

/// How many declarations of each kind the process held when an artifact's
/// image was mapped.
///
/// The registry lists the newest submission first, so an entry point keeps the
/// first `total - baseline` entries: exactly the declarations its image added.
/// The declarations the process already holds - an earlier module's, or a
/// generation the host keeps mapped after a reload - are left alone. A
/// statically linked build and a test binary have no baseline and keep
/// everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeclarationBaseline {
    /// Components declared before the image was mapped.
    pub components: usize,
    /// Systems declared before the image was mapped.
    pub systems: usize,
    /// Script components declared before the image was mapped.
    pub scripts: usize,
    /// Resources declared before the image was mapped.
    pub resources: usize,
    /// Asset types declared before the image was mapped.
    pub assets: usize,
    /// Value types declared before the image was mapped.
    pub value_types: usize,
}

impl DeclarationBaseline {
    /// Counts every declaration the process holds now.
    pub fn current() -> Self {
        Self {
            components: inventory::iter::<PillComponentDescriptor>
                .into_iter()
                .count(),
            systems: inventory::iter::<PillSystemDescriptor>.into_iter().count(),
            scripts: inventory::iter::<PillScriptDescriptor>.into_iter().count(),
            resources: inventory::iter::<PillResourceDescriptor>
                .into_iter()
                .count(),
            assets: inventory::iter::<PillAssetDescriptor>.into_iter().count(),
            value_types: inventory::iter::<crate::component_registry::PillValueTypeDescriptor>
                .into_iter()
                .count(),
        }
    }
}

thread_local! {
    /// The baseline the current registration walk starts at, when one is set.
    static DECLARATION_BASELINE: Cell<Option<DeclarationBaseline>> = const { Cell::new(None) };
}

/// Runs `register` with `baseline` as the number of declarations the process
/// already held.
///
/// The host calls an artifact's entry point inside this function, passing the
/// baseline it took before mapping that artifact's image, so the walk keeps
/// only the declarations that image added. Everything else - a static build's
/// entry point, a test, a module the host links - runs without one and
/// registers every declaration the process holds.
pub fn with_declaration_baseline<R>(
    baseline: DeclarationBaseline,
    register: impl FnOnce() -> R,
) -> R {
    let previous_baseline = DECLARATION_BASELINE.with(|cell| cell.replace(Some(baseline)));
    let registration_result = register();
    DECLARATION_BASELINE.with(|cell| cell.set(previous_baseline));
    registration_result
}

/// The baseline the current registration walk starts at, or zero.
pub fn declaration_baseline() -> DeclarationBaseline {
    DECLARATION_BASELINE.with(Cell::get).unwrap_or_default()
}

/// Whether a registration walk is running under a declaration baseline.
///
/// Only a scoped walk can tell a name that repeats because one declaration
/// arrived twice from two types that share it. [`check_declared_names_unique`]
/// uses this to decide which kinds it can check at all.
pub fn has_declaration_baseline() -> bool {
    DECLARATION_BASELINE.with(Cell::get).is_some()
}

// =============================================================================
// Types
// =============================================================================

/// One ECS system declared with `#[system]`.
pub struct PillSystemDescriptor {
    /// Name the system is registered under, which is what logs, the editor's
    /// Systems tab and a hot patch all use to find it.
    pub name: &'static str,
    /// Sort key within the phase; a lower value registers first. Equal values
    /// are ordered by [`Self::name`] within one artifact and by registration
    /// order across artifacts.
    pub order: i32,
    /// The crate the system is declared in, which decides the one image that
    /// registers it ([`is_registered_by_this_walk`]).
    pub declaring_crate: &'static str,
    /// The phase of the frame the system runs in.
    ///
    /// The walk sorts by it first, so a post-project declaration is registered
    /// after every project one whatever its order number is.
    pub phase: RunPhase,
    /// Registers the system with the engine.
    ///
    /// A function pointer instead of the system itself. The attribute emits
    /// the call, so the system's parameter tuple is worked out where the
    /// system is declared, just as in a hand-written
    /// `register_system_with_options` call.
    pub register: fn(&mut Engine),
}

inventory::collect!(PillSystemDescriptor);

/// One script component declared with `#[script]`.
pub struct PillScriptDescriptor {
    /// The crate the script is declared in, which decides the one image that
    /// registers it ([`is_registered_by_this_walk`]).
    pub declaring_crate: &'static str,
    /// Registers the script with a world.
    ///
    /// A function pointer rather than the type itself: the attribute emits the
    /// call, so the component type is named at its own declaration site.
    pub register: fn(&mut World),
}

inventory::collect!(PillScriptDescriptor);

/// One ECS resource declared with `#[derive(PillResource)]`.
pub struct PillResourceDescriptor {
    /// The type's stored name, `<crate>::<Type>`.
    pub type_name: &'static str,
    /// Declares the resource with a world.
    ///
    /// A function pointer rather than the type itself, so the derive emits the
    /// call and the type is named where it is declared.
    pub register: fn(&mut World),
}

inventory::collect!(PillResourceDescriptor);

/// One asset type declared with `#[derive(PillAsset)]`.
pub struct PillAssetDescriptor {
    /// The type's stored name, `<crate>::<Type>`.
    pub type_name: &'static str,
    /// Declares the asset type with a world.
    ///
    /// A function pointer rather than the type itself. The derive emits the
    /// call, so it decides there whether the type imports from a source file
    /// or is its own document file.
    pub register: fn(&mut World),
}

inventory::collect!(PillAssetDescriptor);

/// A type name this artifact declares twice within one kind of declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateDeclaredName {
    /// The kind both declarations are: `component`, `resource`, `asset type`
    /// or `value type`.
    pub kind: &'static str,
    /// The name both declarations carry.
    pub type_name: &'static str,
}

/// What one declaration says about its type's shape.
///
/// Two declarations can share a name without being a collision, because the
/// same type can arrive twice. The shape is what tells that harmless repeat
/// apart from two different types that share a name.
///
/// This is [`PartialEq`] and not [`Eq`] because a field decorator can carry a
/// float.
#[derive(Clone, Copy, PartialEq)]
enum DeclaredShape {
    /// A component: its persistable flag and field layout.
    Component {
        persistable: bool,
        fields: &'static [ComponentFieldDescriptor],
    },
    /// A mirrored value type: its size, alignment and field layout.
    ValueType {
        size: usize,
        align: usize,
        fields: &'static [ComponentFieldDescriptor],
    },
}

// =============================================================================
// Free Functions
// =============================================================================

/// Whether the walk that is running registers what `declaring_crate` declares.
///
/// An image holds the declarations of every crate it links, not only of its
/// own. An extension's editor crate links the runtime crate, and a statically
/// linked game links all of them. Registering all of them in every walk would
/// run one system several times a frame, so each crate has one walk:
///
/// - A crate that is a module of its own ([`Engine::set_system_owner_name`])
///   belongs to that module's walk.
/// - Any other crate belongs to the image that links it. That is the loaded
///   library when the walk has a baseline. In a static build every module
///   shares one image, so it is the project's walk.
fn is_registered_by_this_walk(engine: &Engine, declaring_crate: &str) -> bool {
    let active_owner = engine.active_system_owner();
    match engine.find_owner_of_crate(declaring_crate) {
        Some(crate_owner) => crate_owner == active_owner,
        None => has_declaration_baseline() || active_owner.extension_index().is_none(),
    }
}

/// Registers every system this artifact declares.
///
/// The artifact's entry point calls this before the artifact's own `register`
/// runs. A first load, every reload and a statically linked build then
/// register the same systems.
///
/// The walk registers in `(phase, order, name)` order. The engine stores its
/// whole list sorted by `(phase, order)` and keeps equal pairs in registration
/// order. This walk therefore only has to give equal values an order within
/// one artifact. Across artifacts, the engine's insertion order decides.
pub fn register_all_systems(engine: &mut Engine) {
    // Step 1: Keep this image's declarations and sort them into the order the
    // schedule runs them in. The registry lists the newest submission first,
    // so the entries above the baseline count are this image's.
    let baseline_system_count = declaration_baseline().systems;
    let mut system_descriptors: Vec<&'static PillSystemDescriptor> =
        inventory::iter::<PillSystemDescriptor>
            .into_iter()
            .collect();
    system_descriptors.truncate(
        system_descriptors
            .len()
            .saturating_sub(baseline_system_count),
    );
    system_descriptors
        .retain(|descriptor| is_registered_by_this_walk(engine, descriptor.declaring_crate));
    system_descriptors.sort_by(|left, right| {
        left.phase
            .cmp(&right.phase)
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.name.cmp(right.name))
    });
    // Step 2: Register each one through the function the attribute emitted.
    for descriptor in system_descriptors {
        (descriptor.register)(engine);
    }
}

/// Registers every script component this artifact declares.
///
/// The artifact's entry point calls this after [`register_all_systems`].
/// Registering a script also registers its component type and records the
/// lifecycle methods its `#[script]` declaration names, so the lifecycle
/// method table always points into the image that is running.
///
/// The walk's order does not matter. The update pass reads each lifecycle
/// method's own order from the registration, and equal orders run by type name
/// rather than by registration order.
pub fn register_all_scripts(engine: &mut Engine) {
    // Step 1: Keep this image's declarations.
    let baseline_script_count = declaration_baseline().scripts;
    let mut script_descriptors: Vec<&'static PillScriptDescriptor> =
        inventory::iter::<PillScriptDescriptor>
            .into_iter()
            .collect();
    script_descriptors.truncate(
        script_descriptors
            .len()
            .saturating_sub(baseline_script_count),
    );
    script_descriptors
        .retain(|descriptor| is_registered_by_this_walk(engine, descriptor.declaring_crate));
    // Step 2: Register each one through the function the attribute emitted.
    for descriptor in script_descriptors {
        (descriptor.register)(engine.world_mut());
    }
}

/// Declares every resource this artifact declares.
///
/// The artifact's entry point calls this after [`register_all_systems`]. A
/// first load, every reload and a statically linked build all declare the same
/// types before the artifact's own `register` runs. `register_resource` records
/// the declaration with no value behind it. An `insert_resource` in `register`
/// then stores the value under that declaration.
///
/// Declarations are sorted by type name. Resources have no execution order,
/// and the sort makes the order the claims are made in - and so the order a
/// claim error is recorded in - the same in every build.
pub fn register_all_resources(world: &mut World) {
    // Step 1: Keep this image's declarations in a stable order.
    let baseline_resource_count = declaration_baseline().resources;
    let mut resource_descriptors: Vec<&'static PillResourceDescriptor> =
        inventory::iter::<PillResourceDescriptor>
            .into_iter()
            .collect();
    resource_descriptors.truncate(
        resource_descriptors
            .len()
            .saturating_sub(baseline_resource_count),
    );
    resource_descriptors.sort_by_key(|descriptor| descriptor.type_name);
    // Step 2: Declare each one through the function the derive emitted.
    for descriptor in resource_descriptors {
        (descriptor.register)(world);
    }
}

/// Declares every asset type this artifact declares.
///
/// The artifact's entry point calls this after [`register_all_resources`]. An
/// imported asset's declaration also records the type's import entry points.
/// Those entry points live in this image, so the declaration is what keeps the
/// world's import registry pointing at code that is still mapped.
pub fn register_all_assets(world: &mut World) {
    // Step 1: Keep this image's declarations in a stable order.
    let baseline_asset_count = declaration_baseline().assets;
    let mut asset_descriptors: Vec<&'static PillAssetDescriptor> =
        inventory::iter::<PillAssetDescriptor>.into_iter().collect();
    asset_descriptors.truncate(asset_descriptors.len().saturating_sub(baseline_asset_count));
    asset_descriptors.sort_by_key(|descriptor| descriptor.type_name);
    // Step 2: Declare each one through the function the derive emitted.
    for descriptor in asset_descriptors {
        (descriptor.register)(world);
    }
}

/// Checks that this artifact declares every type name once per kind.
///
/// A declared type is named `<crate>::<Type>`, with no module path. Two types of
/// one name in different modules of a crate would therefore claim one identity:
/// one column, one scene key, one C# struct. A macro sees only its own item and
/// cannot catch that, so the artifact entry point checks here, before anything
/// registers. Each kind is checked separately, because one type may
/// legitimately be, for example, both a mirrored value type and an asset.
///
/// The same type can legitimately arrive twice, and a walk without a
/// [`declaration_baseline`] sees both copies. Components and value types carry
/// their layout, so a repeat whose shape agrees is read as that second copy. A
/// resource or an asset descriptor carries no layout, so a repeat of one of
/// those can only be checked when the walk is scoped to one image.
///
/// # Errors
///
/// Returns the first [`DuplicateDeclaredName`] found.
pub fn check_declared_names_unique() -> Result<(), DuplicateDeclaredName> {
    let baseline = declaration_baseline();

    let mut component_descriptors: Vec<&PillComponentDescriptor> =
        inventory::iter::<PillComponentDescriptor>
            .into_iter()
            .collect();
    component_descriptors.truncate(
        component_descriptors
            .len()
            .saturating_sub(baseline.components),
    );
    let mut component_shapes: HashMap<&'static str, DeclaredShape> = HashMap::new();
    for component_descriptor in component_descriptors {
        let component_shape = DeclaredShape::Component {
            persistable: component_descriptor.persistable,
            fields: component_descriptor.fields,
        };
        match component_shapes.get(component_descriptor.type_name) {
            Some(recorded_shape) if *recorded_shape == component_shape => {}
            Some(_) => {
                return Err(DuplicateDeclaredName {
                    kind: "component",
                    type_name: component_descriptor.type_name,
                })
            }
            None => {
                component_shapes.insert(component_descriptor.type_name, component_shape);
            }
        }
    }

    // Read the inventory's own order here, not `value_type_descriptors()`:
    // that helper sorts by type name for the host, and the baseline cut needs
    // the newest submissions first.
    let mut value_type_descriptors: Vec<&crate::component_registry::PillValueTypeDescriptor> =
        inventory::iter::<crate::component_registry::PillValueTypeDescriptor>().collect();
    value_type_descriptors.truncate(
        value_type_descriptors
            .len()
            .saturating_sub(baseline.value_types),
    );
    let mut value_type_shapes: HashMap<&'static str, DeclaredShape> = HashMap::new();
    for value_type_descriptor in value_type_descriptors {
        let value_type_shape = DeclaredShape::ValueType {
            size: value_type_descriptor.size,
            align: value_type_descriptor.align,
            fields: value_type_descriptor.fields,
        };
        match value_type_shapes.get(value_type_descriptor.type_name) {
            Some(recorded_shape) if *recorded_shape == value_type_shape => {}
            Some(_) => {
                return Err(DuplicateDeclaredName {
                    kind: "value type",
                    type_name: value_type_descriptor.type_name,
                })
            }
            None => {
                value_type_shapes.insert(value_type_descriptor.type_name, value_type_shape);
            }
        }
    }

    // A walk without a baseline sees every declaration the binary holds, so a
    // name can repeat by design. Only a scoped walk can tell a collision from a
    // copy for the kinds that carry no layout.
    if has_declaration_baseline() {
        let mut resource_descriptors: Vec<&PillResourceDescriptor> =
            inventory::iter::<PillResourceDescriptor>
                .into_iter()
                .collect();
        resource_descriptors.truncate(
            resource_descriptors
                .len()
                .saturating_sub(baseline.resources),
        );
        let mut asset_descriptors: Vec<&PillAssetDescriptor> =
            inventory::iter::<PillAssetDescriptor>.into_iter().collect();
        asset_descriptors.truncate(asset_descriptors.len().saturating_sub(baseline.assets));
        let opaque_kinds: [(&'static str, Vec<&'static str>); 2] = [
            (
                "resource",
                resource_descriptors
                    .into_iter()
                    .map(|descriptor| descriptor.type_name)
                    .collect(),
            ),
            (
                "asset type",
                asset_descriptors
                    .into_iter()
                    .map(|descriptor| descriptor.type_name)
                    .collect(),
            ),
        ];
        for (kind, type_names) in opaque_kinds {
            if let Some(duplicate) = first_repeated_name(kind, type_names) {
                return Err(duplicate);
            }
        }
    }
    Ok(())
}

/// Returns the first name in `type_names` that one kind of declaration carries
/// twice.
fn first_repeated_name(
    kind: &'static str,
    type_names: impl IntoIterator<Item = &'static str>,
) -> Option<DuplicateDeclaredName> {
    let mut seen_type_names = HashSet::new();
    for type_name in type_names {
        if !seen_type_names.insert(type_name) {
            return Some(DuplicateDeclaredName { kind, type_name });
        }
    }
    None
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A name one kind carries twice is refused, and the refusal says which
    /// kind and which name.
    #[test]
    fn a_name_declared_twice_is_reported_with_its_kind() {
        let duplicate = first_repeated_name("component", ["a::One", "a::Two", "a::One"])
            .expect("the repeat is found");
        assert_eq!(duplicate.kind, "component");
        assert_eq!(duplicate.type_name, "a::One");
    }

    /// Distinct names are accepted, in any order.
    #[test]
    fn distinct_names_are_accepted() {
        assert!(first_repeated_name("resource", ["a::One", "a::Two", "b::One"]).is_none());
        assert!(first_repeated_name("asset type", std::iter::empty()).is_none());
    }
}
