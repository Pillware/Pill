//! The settings list: every key a project's settings file accepts, as one YAML
//! document.
//!
//! # Responsibilities
//!
//! - Prints the settings index as the documented YAML list: the project
//!   metadata, the entries the host declares, every module, and the per-build
//!   overrides a build target is written under.
//! - Says, above every key, when a change takes effect and what the key does,
//!   read from the declaration.
//!
//! # Design
//!
//! The list is documentation, not a file anything parses: comments carry the
//! explanations and every key is written with the default it takes. It is
//! generated rather than written by hand so it cannot drift from the
//! declarations, which is why it lives beside the index that reads them.

// Standard library
// (none beyond what the module already uses)

// Current crate
use pill_engine_core::{OwnedSettingSpec, SettingsValue};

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
pub fn render(index: &SettingsIndex) -> String {
    let mut lines = header_lines(index);
    lines.push(String::new());
    lines.extend(comment_lines(&index.metadata_description, ""));
    for (key, description) in &index.metadata {
        lines.extend(comment_lines(description, ""));
        lines.push(format!("{key}: null"));
    }
    for entry in &index.schemas {
        lines.push(String::new());
        lines.extend(comment_lines(&entry.description, ""));
        lines.push(format!("{}:", entry.name));
        lines.extend(entry_lines(&entry.settings, "  "));
    }
    lines.push(String::new());
    lines.push("modules:".to_string());
    lines.extend(comment_lines(
        &format!(
            "Modules that declare only `{}`: {}.",
            index.facts.enabled.key,
            index.enabled_only_modules.join(", ")
        ),
        "  ",
    ));
    for entry in &index.modules {
        lines.extend(comment_lines(&entry.description, "  "));
        lines.push(format!("  {}:", entry.name));
        lines.extend(entry_lines(&entry.settings, "    "));
    }
    lines.extend(build_target_lines());
    let mut document = lines.join("\n");
    document.push('\n');
    document
}

/// The comment that opens the list: the two files, the environment form and
/// each timing, as the code names and explains them.
fn header_lines(index: &SettingsIndex) -> Vec<String> {
    let mut lines = comment_lines(
        &format!(
            "Every setting {} accepts, with its default value, read from the declarations in \
             this checkout.",
            index.settings_file
        ),
        "",
    );
    lines.extend(comment_lines(
        &format!(
            "{}: {}",
            index.local_settings_file, index.local_settings_description
        ),
        "",
    ));
    lines.extend(comment_lines(&index.environment_variable_description, ""));
    for (timing, description) in &index.facts.timing_descriptions {
        lines.extend(comment_lines(&format!("[{timing}] {description}"), ""));
    }
    lines
}

/// One entry's settings: the keys with no group first, then each group as a
/// nested mapping, in the order the groups first appear.
fn entry_lines(settings: &[OwnedSettingSpec], indent: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for setting in settings.iter().filter(|setting| setting.group.is_empty()) {
        lines.extend(comment_lines(&setting_note(setting), indent));
        lines.push(format!(
            "{indent}{}: {}",
            setting.key,
            yaml(&setting.default)
        ));
    }
    let mut groups: Vec<(&str, Vec<&OwnedSettingSpec>)> = Vec::new();
    for setting in settings.iter().filter(|setting| !setting.group.is_empty()) {
        match groups
            .iter_mut()
            .find(|(group, _)| *group == setting.group.as_str())
        {
            Some((_, grouped)) => grouped.push(setting),
            None => groups.push((setting.group.as_str(), vec![setting])),
        }
    }
    for (group, grouped) in groups {
        lines.push(format!("{indent}{group}:"));
        for setting in grouped {
            lines.extend(comment_lines(
                &setting_note(setting),
                &format!("{indent}  "),
            ));
            lines.push(format!(
                "{indent}  {}: {}",
                setting.key,
                yaml(&setting.default)
            ));
        }
    }
    lines
}

/// The comment above one key: when it takes effect, its range, and what it
/// does.
fn setting_note(setting: &OwnedSettingSpec) -> String {
    let mut details = vec![setting.timing.as_str().to_string()];
    match (setting.minimum, setting.maximum) {
        (Some(minimum), Some(maximum)) => {
            details.push(format!(
                "{} to {}",
                bound_text(minimum),
                bound_text(maximum)
            ));
        }
        (Some(minimum), None) => details.push(format!("at least {}", bound_text(minimum))),
        (None, Some(maximum)) => details.push(format!("at most {}", bound_text(maximum))),
        (None, None) => {}
    }
    let note = format!("[{}]", details.join(", "));
    if setting.description.is_empty() {
        note
    } else {
        format!("{note} {}", setting.description)
    }
}

/// A declared bound as the declaration writes it: `1`, never `1.0`.
fn bound_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// The per-build overrides a build target is written under.
///
/// This section is the shape the file uses now: `targets:` at the top level was
/// replaced by one section per frontend, and each holds the settings every build
/// of it shares plus one document per named target.
fn build_target_lines() -> Vec<String> {
    let mut lines = vec![String::new()];
    lines.extend(comment_lines(
        "The per-build overrides: one section per frontend, holding the settings every build of \
         it shares (`general:`) and one document per named target (`targets:`). An overlay says \
         how a shipped build differs - the entries it loads and the build options it turns on - \
         and a device build names its board and its flash limit under `device:`.",
        "",
    ));
    lines.push("build_target_overrides:".to_string());
    for frontend in ["standalone", "web", "embedded"] {
        lines.push(format!("  {frontend}:"));
        lines.push("    general:".to_string());
        if frontend == "embedded" {
            lines.extend(comment_lines(
                "The board folder this build resolves against, and how full its flash may get.",
                "      ",
            ));
            lines.push("      device:".to_string());
            lines.push("        board: null".to_string());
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

/// `text` as YAML comment lines at `indent`, wrapped to the comment width.
fn comment_lines(text: &str, indent: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let width = COMMENT_WIDTH.saturating_sub(indent.len() + 2).max(40);
    let mut lines = Vec::new();
    for wrapped in wrap(text, width) {
        lines.push(format!("{indent}# {wrapped}"));
    }
    lines
}

/// `text`'s words wrapped to `width` characters.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.len() + 1 + word.len() > width {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// A float as the declaration writes it: an integral value keeps its `.0`.
fn float_text(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') || text.contains("inf") || text.contains("NaN") {
        text
    } else {
        format!("{text}.0")
    }
}

/// A default value as YAML.
pub fn yaml(value: &SettingsValue) -> String {
    match value {
        SettingsValue::Bool(flag) => flag.to_string(),
        SettingsValue::Integer(integer) => integer.to_string(),
        SettingsValue::Float(float) => float_text(*float),
        SettingsValue::Text(text) => {
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
        }
        SettingsValue::List(items) => {
            let items: Vec<String> = items.iter().map(yaml).collect();
            format!("[{}]", items.join(", "))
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
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        SettingsIndex::read(&root).expect("the checkout reads")
    }

    #[test]
    fn the_list_names_every_entry_and_the_new_build_section() {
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
