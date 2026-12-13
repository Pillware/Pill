//! The settings list: every key a project's settings file accepts, as one YAML
//! document.
//!
//! # Responsibilities
//!
//! - Renders the settings index as the documented YAML list: the project
//!   metadata, the entries the host declares, every module, and the per-build
//!   overrides that hold a build target's settings.
//! - Writes, above every key, when a change takes effect and what the key
//!   does, both read from the declaration.
//!
//! # Design
//!
//! The list is documentation. Nothing uses it to configure a project. The
//! `devops` suite reads it only to check that it is valid YAML holding the
//! expected keys. Comments carry the explanations, and every key is written
//! with the default it takes. The list is generated from the declarations
//! rather than typed out, so it cannot drift from them. That is why this file
//! sits beside [`SettingsIndex`], the reader of those declarations.

// External crates
use pill_engine_core::{OwnedSettingSpec, SettingsValue};

// Current crate
use crate::index::SettingsIndex;

// =============================================================================
// Constants
// =============================================================================

/// The width a description comment is wrapped to, indentation included.
pub const COMMENT_WIDTH: usize = 100;

// =============================================================================
// Rendering
// =============================================================================

/// The whole list, as one YAML document.
pub fn render(settings_index: &SettingsIndex) -> String {
    // Step 1: the comment that opens the list, and the project metadata keys.
    let mut lines = opening_comment_lines(settings_index);
    lines.push(String::new());
    lines.extend(comment_lines(&settings_index.metadata_description, ""));
    for (key, description) in &settings_index.metadata {
        lines.extend(comment_lines(description, ""));
        lines.push(format!("{key}: null"));
    }
    // Step 2: the entries the host declares.
    for schema_entry in &settings_index.schemas {
        lines.push(String::new());
        lines.extend(comment_lines(&schema_entry.description, ""));
        lines.push(format!("{}:", schema_entry.name));
        lines.extend(entry_lines(&schema_entry.settings, "  "));
    }
    // Step 3: every module, below a note naming the modules whose only
    // setting is `enabled`.
    lines.push(String::new());
    lines.push("modules:".to_string());
    lines.extend(comment_lines(
        &format!(
            "Modules that declare only `{}`: {}.",
            settings_index.facts.enabled.key,
            settings_index.enabled_only_modules.join(", ")
        ),
        "  ",
    ));
    for module_entry in &settings_index.modules {
        lines.extend(comment_lines(&module_entry.description, "  "));
        lines.push(format!("  {}:", module_entry.name));
        lines.extend(entry_lines(&module_entry.settings, "    "));
    }
    // Step 4: the per-build overrides.
    lines.extend(build_target_override_lines());
    let mut document = lines.join("\n");
    document.push('\n');
    document
}

/// Builds the comment block that opens the list. It names the two settings
/// files, says how an environment variable names a setting, and explains what
/// each timing means.
fn opening_comment_lines(settings_index: &SettingsIndex) -> Vec<String> {
    let mut lines = comment_lines(
        &format!(
            "Every setting {} accepts, with its default value, read from the declarations in \
             this checkout.",
            settings_index.settings_file
        ),
        "",
    );
    lines.extend(comment_lines(
        &format!(
            "{}: {}",
            settings_index.local_settings_file, settings_index.local_settings_description
        ),
        "",
    ));
    lines.extend(comment_lines(
        &settings_index.environment_variable_description,
        "",
    ));
    for (timing, description) in &settings_index.facts.timing_descriptions {
        lines.extend(comment_lines(&format!("[{timing}] {description}"), ""));
    }
    lines
}

/// Builds one entry's settings. Keys without a group come first. Each group
/// follows as a nested mapping, in the order the groups first appear.
fn entry_lines(entry_settings: &[OwnedSettingSpec], indent: &str) -> Vec<String> {
    let mut lines = Vec::new();
    // Step 1: the keys that sit directly under the entry.
    for ungrouped_setting in entry_settings
        .iter()
        .filter(|setting| setting.group.is_empty())
    {
        lines.extend(comment_lines(&setting_note(ungrouped_setting), indent));
        lines.push(format!(
            "{indent}{}: {}",
            ungrouped_setting.key,
            yaml(&ungrouped_setting.default)
        ));
    }
    // Step 2: collect the grouped settings, in the order their groups first
    // appear.
    let mut groups: Vec<(&str, Vec<&OwnedSettingSpec>)> = Vec::new();
    for grouped_setting in entry_settings
        .iter()
        .filter(|setting| !setting.group.is_empty())
    {
        match groups
            .iter_mut()
            .find(|(group, _)| *group == grouped_setting.group.as_str())
        {
            Some((_, group_settings)) => group_settings.push(grouped_setting),
            None => groups.push((grouped_setting.group.as_str(), vec![grouped_setting])),
        }
    }
    // Step 3: each group as a nested mapping.
    for (group, group_settings) in groups {
        lines.push(format!("{indent}{group}:"));
        for setting_in_group in group_settings {
            lines.extend(comment_lines(
                &setting_note(setting_in_group),
                &format!("{indent}  "),
            ));
            lines.push(format!(
                "{indent}  {}: {}",
                setting_in_group.key,
                yaml(&setting_in_group.default)
            ));
        }
    }
    lines
}

/// Builds the comment written above one key. It says when the setting takes
/// effect, its allowed range when the declaration gives one, and what the
/// setting does.
fn setting_note(setting: &OwnedSettingSpec) -> String {
    let mut note_parts = vec![setting.timing.as_str().to_string()];
    match (setting.minimum, setting.maximum) {
        (Some(minimum), Some(maximum)) => {
            note_parts.push(format!(
                "{} to {}",
                bound_text(minimum),
                bound_text(maximum)
            ));
        }
        (Some(minimum), None) => note_parts.push(format!("at least {}", bound_text(minimum))),
        (None, Some(maximum)) => note_parts.push(format!("at most {}", bound_text(maximum))),
        (None, None) => {}
    }
    let note = format!("[{}]", note_parts.join(", "));
    if setting.description.is_empty() {
        note
    } else {
        format!("{note} {}", setting.description)
    }
}

/// Writes a declared bound the way the declaration writes it: `1`, never
/// `1.0`.
fn bound_text(bound: f64) -> String {
    if bound.fract() == 0.0 && bound.abs() < 1e15 {
        format!("{}", bound as i64)
    } else {
        format!("{bound}")
    }
}

/// The per-build overrides: one section per frontend.
///
/// Each frontend holds the settings every build of it shares (`general:`) and
/// one document per named target (`targets:`).
fn build_target_override_lines() -> Vec<String> {
    let mut lines = vec![String::new()];
    lines.extend(comment_lines(
        "The per-build overrides: one section per frontend, holding the settings every build of \
         it shares (`general:`) and one document per named target (`targets:`). An overlay says \
         how a shipped build differs - the entries it loads and the build options it turns on - \
         and a device build names its embedded device config and its flash limit under `device:`.",
        "",
    ));
    lines.push("build_target_overrides:".to_string());
    for frontend in ["standalone", "web", "embedded_device"] {
        lines.push(format!("  {frontend}:"));
        lines.push("    general:".to_string());
        if frontend == "embedded_device" {
            lines.extend(comment_lines(
                "The embedded device config folder this build resolves against, and how full its flash may get.",
                "      ",
            ));
            lines.push("      device:".to_string());
            lines.push("        embedded_device: null".to_string());
            lines.push("        flash_use_limit_percent: 90".to_string());
        }
        lines.push("      host: {}".to_string());
        lines.push("      engine: {}".to_string());
        lines.push("      modules: {}".to_string());
        lines.push("    targets:".to_string());
        lines.extend(comment_lines(
            "One document per build, under a name this file chooses.",
            "      ",
        ));
        lines.push("      <name>: {}".to_string());
    }
    lines
}

// =============================================================================
// Text
// =============================================================================

/// Writes `text` as YAML comment lines at `indent`, wrapped to the comment
/// width.
fn comment_lines(text: &str, indent: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let width = COMMENT_WIDTH.saturating_sub(indent.len() + 2).max(40);
    let mut lines = Vec::new();
    for wrapped_line in wrap_text(text, width) {
        lines.push(format!("{indent}# {wrapped_line}"));
    }
    lines
}

/// Wraps `text`'s words to `width` characters.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current_line = String::new();
    for word in text.split_whitespace() {
        if !current_line.is_empty() && current_line.len() + 1 + word.len() > width {
            lines.push(std::mem::take(&mut current_line));
        }
        if !current_line.is_empty() {
            current_line.push(' ');
        }
        current_line.push_str(word);
    }
    if !current_line.is_empty() {
        lines.push(current_line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Writes a float so it still reads as a float in YAML: a whole number keeps
/// its `.0`.
fn float_text(float: f64) -> String {
    let text = format!("{float}");
    if text.contains('.') || text.contains('e') || text.contains("inf") || text.contains("NaN") {
        text
    } else {
        format!("{text}.0")
    }
}

/// Writes a setting value as YAML text.
pub fn yaml(setting_value: &SettingsValue) -> String {
    match setting_value {
        SettingsValue::Bool(boolean) => boolean.to_string(),
        SettingsValue::Integer(integer) => integer.to_string(),
        SettingsValue::Float(float) => float_text(*float),
        SettingsValue::Text(text) => {
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
        }
        SettingsValue::List(items) => {
            let item_texts: Vec<String> = items.iter().map(yaml).collect();
            format!("[{}]", item_texts.join(", "))
        }
        SettingsValue::Table(_) => "{}".to_string(),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn index() -> SettingsIndex {
        let checkout_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        SettingsIndex::read(&checkout_root).expect("the checkout reads")
    }

    #[test]
    fn the_list_names_every_entry_and_the_build_target_overrides_section() {
        let document = render(&index());
        assert!(document.contains("\nhost:\n"), "{document}");
        assert!(document.contains("\nengine:\n"));
        assert!(document.contains("\nmodules:\n"));
        assert!(document.contains("  pill_physics:\n"));
        assert!(document.contains("build_target_overrides:\n"));
        assert!(
            !document.contains("\ntargets:\n"),
            "the old section is not offered"
        );
    }

    #[test]
    fn a_setting_is_written_with_its_default_and_its_note() {
        let document = render(&index());
        assert!(
            document.contains("# [startup] World gravity along y"),
            "{document}"
        );
        assert!(document.contains("gravity_y: -9.81"));
        assert!(document.contains("interpreter: false"));
    }

    #[test]
    fn a_value_is_written_as_yaml() {
        assert_eq!(yaml(&SettingsValue::Bool(true)), "true");
        assert_eq!(yaml(&SettingsValue::Integer(4)), "4");
        assert_eq!(
            yaml(&SettingsValue::Text("a \"b\"".to_string())),
            "\"a \\\"b\\\"\""
        );
        assert_eq!(
            yaml(&SettingsValue::List(vec![
                SettingsValue::Integer(240),
                SettingsValue::Integer(280)
            ])),
            "[240, 280]"
        );
    }
}
