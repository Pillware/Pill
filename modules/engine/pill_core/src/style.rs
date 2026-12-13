//! The styling roles of terminal output, as the [`PillStyle`] trait.
//!
//! # Responsibilities
//!
//! - Own the [`PillStyle`] trait. It turns a piece of text into a styled
//!   string for each output role: module objects, general objects, specific
//!   objects, names, and the severity levels.
//!
//! # Design
//!
//! The trait lists the roles and the platform layer implements them for the
//! target. The `&str` implementations live in [`crate::platform::styling`],
//! beside the other target splits, so this module holds no
//! `cfg(target_arch)` gate and owns only the trait.
//!
//! There is one implementation per target. On native it colors the text with
//! the crate's own ANSI styling ([`crate::platform::ansi`]); module objects
//! and the severity levels also become bold. On `wasm32` it returns plain
//! text, keeping the quotation marks around names.
//!
//! The trait is re-exported at the crate root and is what [`error`]'s
//! terminal renderer styles through.
//!
//! [`error`]: crate::error

// =============================================================================
// PillStyle trait
// =============================================================================

/// Gives each kind of text in terminal output its own style.
///
/// There is one method per role: module objects, general objects, specific
/// objects, names, and the three severity levels (error, warning and debug).
/// An implementation decides how each role looks.
///
/// The crate provides one implementation for `&str` per target. On native it
/// colors the text, and some roles also become bold. On `wasm32` it returns
/// plain text, with names still in quotation marks.
///
/// # Examples
///
/// ```
/// use pill_core::PillStyle;
///
/// let styled = "Engine".module_object_style();
/// assert!(!styled.is_empty());
/// ```
pub trait PillStyle {
    /// Style a large module object (Engine, Renderer, Window, and so on).
    ///
    /// Changes the color and adds bold weight.
    fn module_object_style(self) -> String;

    /// Style a general object (Scene, Component, System, Resource, and so on).
    ///
    /// Changes the color.
    fn general_object_style(self) -> String;

    /// Style a specific object (CameraComponent, Texture, Mesh, and so on).
    ///
    /// Changes the color.
    fn specific_object_style(self) -> String;

    /// Style a name, changing the color and adding quotation marks.
    fn name_style(self) -> String;

    /// Style an error message, changing the color and adding bold weight.
    fn error_style(self) -> String;

    /// Style a warning message, changing the color and adding bold weight.
    fn warn_style(self) -> String;

    /// Style a debug message, changing the color and adding bold weight.
    fn debug_style(self) -> String;
}
