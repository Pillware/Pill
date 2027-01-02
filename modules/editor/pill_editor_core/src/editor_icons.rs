//! The icon a component, resource or asset type shows in the editor.
//!
//! # Responsibilities
//!
//! - [`IconDeclaration`]: one type's declared icon, and whether it is the icon
//!   an entity carrying the type shows in a scene viewport.
//! - [`IconRegistry`]: the declarations, in the order the editor modules
//!   declared them, and the lookups every icon surface asks.
//! - [`icon_registry_mut`] and [`icon_registry`]: the world resource an editor
//!   module writes from its `register`.
//! - The resolution helpers the surfaces call: a declared icon first, then the
//!   inspector's guess or the sliders icon.
//!
//! # Design
//!
//! A type's icon is declared rather than guessed. An extension sets it from its
//! editor crate's `register`, the same way a tool registry or a gizmo override
//! is set, so a game build never carries it and a reload re-declares it into
//! the same slot.
//!
//! The declaration is keyed by the stored type name (`<crate>::<Type>`), which
//! components, resources and asset types share, and it holds a typed [`Icon`]
//! rather than a name: a misspelt icon cannot compile.
//!
//! The registry is plain data a reloaded image re-declares, so nothing in it
//! points into the image that declared it.

// Standard library
use std::fmt;

// External crates
use pill_engine::World;

// Current crate
pub use crate::icons::Icon;
use crate::inspector;
use crate::type_names::names_same_declared_type;

/// The name [`IconRegistry`] registers under.
pub const RESOURCE_NAME: &str = "pill_editor_core::IconRegistry";

/// The icon one type declares, and whether it is the badge entities carrying
/// the type show in a scene viewport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconDeclaration {
    /// The stored type name the declaration is for: `<crate>::<Type>`.
    pub type_name: String,
    /// The icon every surface draws for the type.
    pub icon: Icon,
    /// Whether an entity carrying this type shows this icon in a scene
    /// viewport. The first declared badge wins, in declaration order.
    pub is_badge: bool,
}

/// Every declared icon, in declaration order.
///
/// One type has one declaration. Re-declaring a type replaces its record in
/// place, which is what a reload relies on: the arriving image's declaration
/// takes the old one's slot, so the order that decides a viewport badge's
/// priority does not move.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IconRegistry {
    /// The declarations, in declaration order.
    declarations: Vec<IconDeclaration>,
}

impl IconRegistry {
    /// Declares `icon` for `type_name`, replacing a declaration the type
    /// already had.
    pub fn declare(&mut self, type_name: impl Into<String>, icon: Icon) {
        self.insert_declaration(type_name.into(), icon, false);
    }

    /// Declares `icon` for `type_name` and marks it as the icon an entity
    /// carrying the type shows in a scene viewport.
    pub fn declare_badge(&mut self, type_name: impl Into<String>, icon: Icon) {
        self.insert_declaration(type_name.into(), icon, true);
    }

    /// The declarations, in declaration order.
    pub fn declarations(&self) -> &[IconDeclaration] {
        &self.declarations
    }

    /// Returns whether no icon has been declared yet.
    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    /// The icon declared for `type_name`, matched in full or by its `::`
    /// suffix.
    ///
    /// A crate may declare its own type by the short name it calls it by, so a
    /// declaration of `MeshRendererComponent` answers for
    /// `pill_rendering::MeshRendererComponent`.
    pub fn find_icon(&self, type_name: &str) -> Option<Icon> {
        self.declarations
            .iter()
            .find(|declaration| names_same_declared_type(&declaration.type_name, type_name))
            .map(|declaration| declaration.icon)
    }

    /// The icon the viewport badge shows for an entity carrying
    /// `component_types`, or `None` when no carried type declares a badge.
    ///
    /// The first declaration in declaration order wins, so an editor module
    /// orders the badges by the order it declares them in.
    pub fn find_badge_icon(&self, component_types: &[String]) -> Option<Icon> {
        self.declarations
            .iter()
            .filter(|declaration| declaration.is_badge)
            .find(|declaration| {
                component_types
                    .iter()
                    .any(|carried| names_same_declared_type(&declaration.type_name, carried))
            })
            .map(|declaration| declaration.icon)
    }

    /// Stores one declaration, replacing the record with the same name.
    fn insert_declaration(&mut self, type_name: String, icon: Icon, is_badge: bool) {
        let declaration = IconDeclaration {
            type_name,
            icon,
            is_badge,
        };
        match self
            .declarations
            .iter_mut()
            .find(|existing| existing.type_name == declaration.type_name)
        {
            Some(existing) => *existing = declaration,
            None => self.declarations.push(declaration),
        }
    }
}

impl pill_engine::Resource for IconRegistry {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some(RESOURCE_NAME)
    }
}

impl fmt::Display for IconRegistry {
    /// Writes one line per declaration, as `type=<name> icon=<icon>
    /// badge=<true or false>`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for declaration in &self.declarations {
            writeln!(
                formatter,
                "type={} icon={} badge={}",
                declaration.type_name,
                declaration.icon.name(),
                declaration.is_badge
            )?;
        }
        Ok(())
    }
}

/// Returns the icon registry, registering its type and inserting an empty one
/// when the world has none.
///
/// An editor module's `register` writes through this, so it runs once per
/// generation: the declarations of the arriving image replace the ones the
/// previous image made.
pub fn icon_registry_mut(world: &mut World) -> &mut IconRegistry {
    crate::commands::ensure_resource::<IconRegistry>(world)
}

/// Returns the icon registry, or `None` when the world holds none yet.
pub fn icon_registry(world: &World) -> Option<&IconRegistry> {
    world.get_resource::<IconRegistry>()
}

/// The icon a component's section header draws: its declaration, or the icon
/// guessed from its type name when the type declares none.
pub fn resolve_component_icon(registry: &IconRegistry, type_name: &str) -> Icon {
    registry
        .find_icon(type_name)
        .unwrap_or_else(|| inspector::pick_component_icon(type_name))
}

/// The icon a scene viewport's entity badge draws: a carried type's declared
/// badge, or the mark guessed from the archetype label when none declares one.
pub fn resolve_badge_icon(
    registry: &IconRegistry,
    component_types: &[String],
    archetype_label: &str,
) -> Option<Icon> {
    registry
        .find_badge_icon(component_types)
        .or_else(|| inspector::pick_badge_icon(archetype_label))
}

/// The icon a world resource's section draws in the Inspector.
///
/// A resource without a declaration shows the sliders every undeclared
/// machinery row uses, so the heading never collapses when the extension that
/// declares it is unloaded.
pub fn resolve_resource_icon(registry: &IconRegistry, resource_name: &str) -> Icon {
    registry
        .find_icon(resource_name)
        .unwrap_or(Icon::SlidersHorizontal)
}

#[cfg(test)]
mod editor_icons_tests;
