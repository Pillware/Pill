//! Reads a crate's `Cargo.toml`: the package name, the build options and the
//! tags that say what kind of module the crate is.
//!
//! # Responsibilities
//!
//! - Reads the package name from a crate's `Cargo.toml`.
//! - Reads the build options table, `[package.metadata.pill.settings.build]`.
//!   This is the one place where a module lists the cargo features a project
//!   may turn on.
//! - Reads the `[package.metadata.pill]` tags: the data crate a renderer draws
//!   with (`renderer_data`) and the build a renderer serves
//!   (`renderer_target`).
//!
//! # Design
//!
//! Only three tables matter, so this file reads tables instead of parsing
//! TOML. It remembers the table header it is under and reads the lines of the
//! tables it cares about. A line it does not understand is skipped, never
//! guessed at. Option rows are inline tables, written as
//! `key = { default = false, description = "..." }`.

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

/// The table a module uses to say what kind of module it is.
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
    /// Whether the feature is on when the project does not set it.
    pub default: bool,
    /// One line saying what the feature does.
    pub description: String,
}

// =============================================================================
// Manifest
// =============================================================================

/// The parts of a crate's manifest that the settings index reads.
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

// =============================================================================
// Free Functions
// =============================================================================

/// Reads the manifest of the crate in `crate_directory`.
///
/// # Errors
///
/// Returns an error when the manifest exists but cannot be read.
///
/// A folder with no manifest is not an error: the result is empty, because a
/// caller that walks crate folders meets folders without one.
pub fn read_manifest(crate_directory: &Path) -> io::Result<Manifest> {
    let manifest_path = crate_directory.join(MANIFEST_FILE_NAME);
    if !manifest_path.is_file() {
        return Ok(Manifest::default());
    }
    let manifest_text = fs::read_to_string(&manifest_path)?;
    Ok(parse_manifest(&manifest_text))
}

/// Reads the package name, the build options and the renderer tags out of
/// manifest text.
///
/// # Panics
///
/// Panics when a build option line has its closing brace before its opening
/// brace, as in `interpreter = }{`. The text between the two braces is used as
/// a range, and that range is invalid when the closing brace comes first.
pub fn parse_manifest(manifest_text: &str) -> Manifest {
    let mut manifest = Manifest::default();
    let mut current_table = String::new();
    for line in manifest_text.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }
        if trimmed_line.starts_with('[') {
            current_table = trimmed_line.to_string();
            continue;
        }
        if current_table == PACKAGE_TABLE {
            if let Some(name_assignment) = trimmed_line.strip_prefix("name") {
                if let Some(name) = parse_quoted_name_value(name_assignment) {
                    manifest.package_name = Some(name);
                }
            }
            continue;
        }
        if current_table == BUILD_OPTIONS_TABLE {
            if let Some((option_name, option_assignment)) = trimmed_line.split_once('=') {
                let option_name = option_name.trim();
                if option_name.is_empty() {
                    continue;
                }
                manifest.build_options.push(BuildOption {
                    name: option_name.to_string(),
                    default: parse_inline_bool_field(option_assignment, "default").unwrap_or(false),
                    description: parse_inline_string_field(option_assignment, "description")
                        .unwrap_or_default(),
                });
            }
            continue;
        }
        if current_table == PILL_METADATA_TABLE {
            if let Some((tag_name, tag_assignment)) = trimmed_line.split_once('=') {
                match tag_name.trim() {
                    "renderer_data" => {
                        manifest.renderer_data = parse_quoted_tag_value(tag_assignment)
                    }
                    "renderer_target" => {
                        manifest.renderer_target = parse_quoted_tag_value(tag_assignment)
                    }
                    _ => {}
                }
            }
        }
    }
    manifest
}

/// Returns the quoted value after a metadata tag's `=`, written with either
/// quote.
fn parse_quoted_tag_value(tag_assignment: &str) -> Option<String> {
    let assignment_text = tag_assignment.trim();
    let quoted_text = assignment_text
        .strip_prefix('=')
        .map(str::trim)
        .unwrap_or(assignment_text);
    let quote_character = quoted_text
        .chars()
        .next()
        .filter(|candidate_quote| *candidate_quote == '"' || *candidate_quote == '\'')?;
    let text_after_quote = &quoted_text[quote_character.len_utf8()..];
    let closing_quote_offset = text_after_quote.find(quote_character)?;
    Some(text_after_quote[..closing_quote_offset].to_string())
}

/// Returns the quoted value after the `=` on a `key = "value"` line.
fn parse_quoted_name_value(name_assignment: &str) -> Option<String> {
    let assignment_text = name_assignment.trim();
    let quoted_text = assignment_text
        .strip_prefix('=')
        .map(str::trim)
        .unwrap_or(assignment_text);
    let text_after_quote = quoted_text.strip_prefix('"')?;
    let closing_quote_offset = text_after_quote.find('"')?;
    Some(text_after_quote[..closing_quote_offset].to_string())
}

/// Returns the quoted text of `key = "text"` inside an inline table, or `None`
/// when the table has no such key.
fn parse_inline_string_field(inline_table: &str, wanted_field_name: &str) -> Option<String> {
    let open_brace_offset = inline_table.find('{')?;
    let close_brace_offset = inline_table.rfind('}')?;
    for entry in inline_table[open_brace_offset + 1..close_brace_offset].split(',') {
        let (entry_name, entry_assignment) = entry.split_once('=')?;
        if entry_name.trim() != wanted_field_name {
            continue;
        }
        let text_after_quote = entry_assignment.trim().strip_prefix('"')?;
        let closing_quote_offset = text_after_quote.find('"')?;
        return Some(text_after_quote[..closing_quote_offset].to_string());
    }
    None
}

/// Returns the boolean written for `key` inside an inline table, or `None` when
/// it is absent or not `true`/`false`.
fn parse_inline_bool_field(inline_table: &str, wanted_field_name: &str) -> Option<bool> {
    let open_brace_offset = inline_table.find('{')?;
    let close_brace_offset = inline_table.rfind('}')?;
    for entry in inline_table[open_brace_offset + 1..close_brace_offset].split(',') {
        let (entry_name, entry_assignment) = entry.split_once('=')?;
        if entry_name.trim() != wanted_field_name {
            continue;
        }
        return match entry_assignment.trim() {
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
