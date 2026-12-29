//! How a module's declared type name matches a stored type name.
//!
//! # Responsibilities
//!
//! - [`names_same_declared_type`]: whether a declaration written as the short
//!   name its crate calls a type by answers for a stored type name.
//!
//! # Design
//!
//! A module declares a type by the short name it calls it by, in an icon
//! declaration or a component placement, while the editor stores the
//! crate-qualified name (`<crate>::<Type>`), or a legacy name that still
//! carries its module path. The comparison accepts both.

// =============================================================================
// Free Functions
// =============================================================================

/// Returns whether `declared` and `stored` name the same type.
///
/// The two match in full, or the stored name ends in the declared one behind a
/// `::`. This is the rule every declaration that names a type follows: one
/// crate names its own type without spelling the crate path, and a name that
/// matches nothing is simply absent.
pub(crate) fn names_same_declared_type(declared: &str, stored: &str) -> bool {
    if pill_engine::type_names::names_same_type(declared, stored) {
        return true;
    }
    match stored.strip_suffix(declared) {
        Some(prefix) => prefix.ends_with("::"),
        None => false,
    }
}
