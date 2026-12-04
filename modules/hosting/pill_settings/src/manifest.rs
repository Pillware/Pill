//! Reading a crate's manifest: its package name, its build options and the
//! tags that say what kind of module it is.
//!
//! # Responsibilities
//!
//! - Reads the package name from a crate's `Cargo.toml`.
//! - Reads the build options table, `[package.metadata.pill.settings.build]`,
//!   which is the one place a module says which cargo features a project may
//!   turn on.
//! - Reads the `[package.metadata.pill]` tags: the data crate a renderer draws
//!   with (`renderer_data`) and the build a renderer serves
//!   (`renderer_target`).
//!
//! # Design
//!
//! Only three tables are needed, so this is a table reader rather than a TOML
//! parser: it tracks the current table header and reads the lines under the
//! ones it cares about. A line it does not understand is skipped, never
//! guessed at, and the option rows are the inline tables the manifests write
//! (`key = { default = false, description = "..." }`).

// Standard library
use std::fs;
use std::io;
use std::path::Path;

// =============================================================================
// Constants
// =============================================================================

/// The manifest's file name.
pub const MANIFEST_FILE_NAME: &str = "Cargo.toml";

/// The table a module declares its build options in.
pub const BUILD_OPTIONS_TABLE: &str = "[package.metadata.pill.settings.build]";

/// The table a module says what kind it is in.
pub const PILL_METADATA_TABLE: &str = "[package.metadata.pill]";

/// The table the package's own name sits in.
const PACKAGE_TABLE: &str = "[package]";

// =============================================================================
// BuildOption
// =============================================================================

/// One cargo feature a project may turn on, as its manifest declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildOption {
    /// The feature's name, which is also the setting's key.
    pub name: String,
    /// What the feature is when the project says nothing.
    pub default: bool,
    /// One line saying what the feature does.
    pub description: String,
}

// =============================================================================
// Manifest
// =============================================================================

/// What a crate's manifest says that a settings index reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// The package name, when the manifest declares one.
    pub package_name: Option<String>,
    /// The build options, in the order the manifest lists them.
    pub build_options: Vec<BuildOption>,
    /// The data crate a renderer draws with, when the crate is a renderer.
    pub renderer_data: Option<String>,
    /// The build a renderer serves, as a cfg expression, when it declares one.
    pub renderer_target: Option<String>,
}

/// Reads a crate folder's manifest.
///
/// # Errors
///
/// Returns an error when the manifest cannot be read. A folder with no manifest
/// has no package name and no build options, which is what a caller that walks
/// folders wants.
pub fn read_manifest(crate_directory: &Path) -> io::Result<Manifest> {
    let path = crate_directory.join(MANIFEST_FILE_NAME);
    if !path.is_file() {
        return Ok(Manifest::default());
    }
    let text = fs::read_to_string(&path)?;
    Ok(parse_manifest(&text))
}

/// Reads the package name and the build options out of manifest text.
pub fn parse_manifest(text: &str) -> Manifest {
    let mut manifest = Manifest::default();
    let mut table = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            table = line.to_string();
            continue;
        }
        if table == PACKAGE_TABLE {
            if let Some(value) = line.strip_prefix("name") {
                if let Some(name) = inline_string(value) {
                    manifest.package_name = Some(name);
                }
            }
            continue;
        }
        if table == BUILD_OPTIONS_TABLE {
            if let Some((name, value)) = line.split_once('=') {
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }
                manifest.build_options.push(BuildOption {
                    name: name.to_string(),
                    default: inline_bool(value, "default").unwrap_or(false),
                    description: inline_string_field(value, "description").unwrap_or_default(),
                });
            }
            continue;
        }
        if table == PILL_METADATA_TABLE {
            if let Some((name, value)) = line.split_once('=') {
                match name.trim() {
                    "renderer_data" => manifest.renderer_data = manifest_string(value),
                    "renderer_target" => manifest.renderer_target = manifest_string(value),
                    _ => {}
                }
            }
        }
    }
    manifest
}

/// The string a metadata line holds, written with either quote.
fn manifest_string(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value.strip_prefix('=').map(str::trim).unwrap_or(value);
    let quote = value
        .chars()
        .next()
        .filter(|quote| *quote == '"' || *quote == '\'')?;
    let rest = &value[quote.len_utf8()..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_string())
}

/// The text a `key = "value"` line holds.
fn inline_string(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value.strip_prefix('=').map(str::trim).unwrap_or(value);
    let value = value.strip_prefix('"')?;
    let end = value.find('"')?;
    Some(value[..end].to_string())
}

/// The string of `key = "text"` inside an inline table.
fn inline_string_field(value: &str, key: &str) -> Option<String> {
    let open = value.find('{')?;
    let close = value.rfind('}')?;
    for field in value[open + 1..close].split(',') {
        let (field_key, field_value) = field.split_once('=')?;
        if field_key.trim() != key {
            continue;
        }
        let field_value = field_value.trim().strip_prefix('"')?;
        let end = field_value.find('"')?;
        return Some(field_value[..end].to_string());
    }
    None
}

/// The flag of `key = true` inside an inline table.
fn inline_bool(value: &str, key: &str) -> Option<bool> {
    let open = value.find('{')?;
    let close = value.rfind('}')?;
    for field in value[open + 1..close].split(',') {
        let (field_key, field_value) = field.split_once('=')?;
        if field_key.trim() != key {
            continue;
        }
        return match field_value.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
    }
    None
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_name_and_the_build_options_are_read() {
        let manifest = parse_manifest(
            r#"
[package]
name = "pill_software_renderer"
edition = "2021"

[features]
interpreter = ["dep:pill_dev_interpreter"]

[package.metadata.pill.settings.build]
interpreter = { default = false, description = "Interpret edited shaders on the processor" }

[package.metadata.pill]
renderer_data = "pill_rendering"
"#,
        );
        assert_eq!(
            manifest.package_name.as_deref(),
            Some("pill_software_renderer")
        );
        assert_eq!(
            manifest.build_options,
            [BuildOption {
                name: "interpreter".to_string(),
                default: false,
                description: "Interpret edited shaders on the processor".to_string(),
            }]
        );
    }

    #[test]
    fn a_manifest_without_the_table_has_no_build_options() {
        let manifest = parse_manifest("[package]\nname = \"pill_audio\"\n");
        assert_eq!(manifest.package_name.as_deref(), Some("pill_audio"));
        assert!(manifest.build_options.is_empty());
    }
}
