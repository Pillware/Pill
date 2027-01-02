//! Registration, the theme path rule and the loaders.
//!
//! # Responsibilities
//!
//! - [`register()`]: declares the `.theme` standalone asset and the font asset
//!   on a world.
//! - The path rule: a game never loads content from `res/editor/`, which a
//!   shipping build leaves out of its asset pack.
//! - [`load_overrides`]: imports a `.theme` file and returns its handle.
//! - [`load_font`]: imports the font a theme layer named and returns its
//!   handle with the store's content version, which a caller compares to
//!   notice an edited file.
//!
//! # Design
//!
//! The path check runs before the asset store sees the path, so a refused path
//! gets a message about the rule, not a filesystem error. It goes through
//! `checked_relative`, which refuses a path that is absolute, climbs out with
//! `..`, or is empty.

// Standard library
use std::path::Path;

// Current crate
use pill_engine_core::asset_metadata::checked_relative;
use pill_engine_core::{AssetManager, Handle, World};

use crate::font::FontAsset;
use crate::overrides::ThemeOverrides;

// =============================================================================
// Path rule
// =============================================================================

/// Checks that a game theme may load `path` and returns it in normalized form.
///
/// # Errors
///
/// A message saying which rule the path breaks: it names something under
/// `editor/`, is absolute, climbs out with `..`, or is empty.
fn check_theme_path(path: &str) -> Result<String, String> {
    let normalized_path = checked_relative(path)?;
    let forward_slash_path = normalized_path.to_string_lossy().replace('\\', "/");
    if forward_slash_path == "editor" || forward_slash_path.starts_with("editor/") {
        return Err(format!(
            "`{path}` is editor-only content; a game theme must be outside `editor/`"
        ));
    }
    Ok(forward_slash_path)
}

// =============================================================================
// Registration and loaders
// =============================================================================

/// A font a theme layer named, loaded.
pub struct LoadedFont {
    /// The font's handle in the asset store.
    pub handle: Handle<FontAsset>,
    /// The store's content version for the font. It changes whenever the
    /// store's copy changes, so a caller compares it instead of hashing the
    /// bytes.
    pub version: Option<u64>,
}

/// Declare the `.theme` standalone asset and the font asset on `world`.
///
/// Call it from the registration of the crate that owns the theme: a project's
/// `install_with_theme`, or the editor's registration. Registering the same
/// type from several binaries is supported. The newest live registration
/// serves the type's import entry points, and an older one drops out when its
/// binary is gone.
pub fn register(world: &mut World) {
    world.register_standalone_asset::<ThemeOverrides>();
    world.register_imported_asset::<FontAsset>();
}

/// Import the `.theme` file at `path` and return its handle.
///
/// `path` is below the project's asset directory and outside `editor/`.
///
/// # Errors
///
/// The path rule's message, or a message saying the world has no
/// `AssetManager`. The file itself can also fail: it could not be read, is not
/// a theme file, or does not fit the override document. A file whose guid
/// already belongs to another loaded theme is refused too.
pub fn load_overrides(world: &mut World, path: &str) -> Result<Handle<ThemeOverrides>, String> {
    let checked_path = check_theme_path(path)?;
    let assets = world
        .get_resource_mut::<AssetManager>()
        .ok_or_else(|| "the engine has no AssetManager".to_string())?;
    let import_outcome = assets
        .import_standalone_asset::<ThemeOverrides>(Path::new(&checked_path))
        .map_err(|error| format!("`{checked_path}` did not load: {error}"))?;
    Ok(import_outcome.handle)
}

/// Import the font a theme layer named and return its handle.
///
/// `path` is below the project's asset directory and follows the same path
/// rule as [`load_overrides`]. A font file with no `.meta` gets one when its
/// directory can be written, so a font named by the code defaults is usable
/// from the first run.
///
/// # Errors
///
/// The path rule's message. Loading also fails when [`register`] was not
/// called, which leaves no asset types registered, or when the world has no
/// `AssetManager`. The file itself can fail: it could not be read or is empty,
/// or the path names an asset of another type. A font whose guid another
/// loaded font already owns is refused as well.
pub fn load_font(world: &mut World, path: &str) -> Result<LoadedFont, String> {
    let checked_path = check_theme_path(path)?;
    let handle = world
        .load_asset::<FontAsset>(&checked_path)
        .map_err(|error| format!("font `{checked_path}` did not load: {error}"))?;
    let version = world
        .get_resource::<AssetManager>()
        .and_then(|assets| assets.content_version(handle));
    Ok(LoadedFont { handle, version })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::check_theme_path;

    #[test]
    fn a_game_may_not_name_editor_content() {
        assert_eq!(check_theme_path("ui/a.theme").unwrap(), "ui/a.theme");
        let refused = check_theme_path("editor/a.theme").unwrap_err();
        assert!(refused.contains("editor/"), "{refused}");
        assert!(check_theme_path("editor").is_err());
    }

    #[test]
    fn a_path_outside_the_asset_directory_is_refused() {
        assert!(check_theme_path("../a.theme").is_err());
        #[cfg(windows)]
        assert!(check_theme_path("C:/a.theme").is_err());
        assert!(check_theme_path("/a.theme").is_err());
    }

    #[test]
    fn a_leading_dot_segment_is_normalized_away() {
        assert_eq!(check_theme_path("./ui/a.theme").unwrap(), "ui/a.theme");
    }
}
