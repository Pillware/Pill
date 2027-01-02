//! How a module's declared type name matches a stored type name.
//!
//! # Responsibilities
//!
//! - [`names_same_declared_type`]: whether a type name a module declared, which
//!   may be the short name without its crate, means a stored type name.
//!
//! # Design
//!
//! An icon declaration or a component placement may name a type by its short
//! name (`<Type>`). The editor stores the crate-qualified name
//! (`<crate>::<Type>`), or a legacy name that still carries its module path.
//! The comparison accepts both.

// =============================================================================
// Free Functions
// =============================================================================

/// Returns whether `declared` and `stored` name the same type.
///
/// They do when the full names match, also when one of them still carries its
/// module path, or when the stored name ends in `::` and the declared one. Icon
/// declarations and component placements both follow this rule, so a crate can
/// name its own type without writing the crate name.
pub(crate) fn names_same_declared_type(declared: &str, stored: &str) -> bool {
    if pill_engine::type_names::names_same_type(declared, stored) {
        return true;
    }
    match stored.strip_suffix(declared) {
        Some(prefix) => prefix.ends_with("::"),
        None => false,
    }
}
