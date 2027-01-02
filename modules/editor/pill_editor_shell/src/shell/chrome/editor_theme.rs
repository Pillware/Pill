//! The shell's final adjustment to the editor's theme before it is installed.
//!
//! # Responsibilities
//!
//! - [`adjust_editor_theme`]: a body a developer edits to try a token value or
//!   a derivation in code, on top of the theme the executable merged from its
//!   layers.
//!
//! The executable raises the theme generation after every hot patch and every
//! module reload. The shell installs the theme again whenever the generation
//! changes, so an edit to this body restyles a running editor within one patch.
//! The hook runs only on those installs, never every frame.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused here on purpose. A patch crate repeats this file's opening lines, so
// the glob must be present for a patched body that names a sibling in the
// shell.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Changes `theme`, the executable's merge of the code default, the user file
/// and the project file, before the shell installs it.
///
/// The shipped body changes nothing. An edit such as
/// `theme.palette.accent = pill_editor_core::theme::Rgba::rgb(0x4a, 0x9e, 0xff);`
/// patches into the running editor. A value meant to stay belongs in a
/// `.theme` file or the code default.
#[pill_hot_fn]
pub fn adjust_editor_theme(theme: &mut pill_editor_core::theme::Theme) {
    let _ = theme;
}

#[cfg(test)]
mod tests {
    // Current crate
    use super::*;

    // The shipped hook leaves the merged theme as it was, so the editor's look
    // is the theme files' alone until a developer edits the body.
    #[test]
    fn the_shipped_hook_changes_nothing() {
        let merged_theme = pill_editor_core::theme::Theme::default();
        let mut adjusted_theme = merged_theme.clone();
        adjust_editor_theme(&mut adjusted_theme);
        assert_eq!(adjusted_theme, merged_theme);
    }
}
