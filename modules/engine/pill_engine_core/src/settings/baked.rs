//! Settings baked into a shipped build: the resolution a build carried, and
//! the values a running game starts with.
//!
//! # Responsibilities
//!
//! - Define [`BakedSettings`], the payload a shipping bundle carries: every
//!   resolved value with the source it came from.
//! - Turn a [`ResolvedSettings`] into that payload and back, so the build and
//!   the game read one resolution instead of two.
//! - Report the values a running build's own schemas do not declare
//!   ([`unknown_paths`]), which is what a stricter startup refuses.
//!
//! # Design
//!
//! A shipped build has no settings files: the resolution is computed at build
//! time by the one resolver and travels in the binary as JSON. JSON rather than
//! generated Rust so the values keep their exact kinds, a list stays a list, and
//! the bundle names no engine type for them.
//!
//! The payload is the resolver's own output, not a second format: a value keeps
//! the source it came from, so a shipped run can say where a number came from
//! exactly as a development run does.
//!
//! A build carries the resolution for every entry it runs, including the
//! entries the project's modules declare, because a module's runtime settings
//! are the point: a shipped game starts with the project's values rather than
//! the module's declared defaults. A path the linked build does not declare - a
//! module the project turned off, or a key that a renamed setting left behind
//! - is reported at startup rather than silently ignored.

// Standard library
use std::collections::BTreeMap;

// External crates
use serde::{Deserialize, Serialize};

// Current crate
use super::project::{
    is_host_entry, ModuleSettingsSchema, ResolvedSettings, ResolvedValue, SettingSource,
    SettingsValue,
};

// =============================================================================
// BakedValue
// =============================================================================

/// One value a build baked, and where it came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BakedValue {
    /// The value in effect.
    pub value: SettingsValue,
    /// The layer that set it.
    #[serde(default)]
    pub source: SettingSource,
}

impl From<&ResolvedValue> for BakedValue {
    fn from(resolved: &ResolvedValue) -> Self {
        Self {
            value: resolved.value.clone(),
            source: resolved.source.clone(),
        }
    }
}

// =============================================================================
// BakedSettings
// =============================================================================

/// Every setting a shipped build resolved, with its provenance.
///
/// The entries map is `entry -> path -> value`, the same shape a resolution
/// holds, so reading it back needs no translation. `build_target` names the
/// build the resolution was for, which is what someone asking about a payload
/// wants to know; it is not a setting.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BakedSettings {
    /// The build the values were resolved for, when the build named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_target: Option<String>,
    /// Every resolved value, entry by entry, path by path.
    #[serde(default)]
    pub entries: BTreeMap<String, BTreeMap<String, BakedValue>>,
}

impl BakedSettings {
    /// The payload for a resolution.
    ///
    /// Only the entries this build runs are carried. An entry the project
    /// turned off keeps its declared defaults in the binary's own schema, so
    /// baking its resolved values would carry numbers nothing reads. A module
    /// the build does not link reads nothing at all. The three entries the host
    /// reads itself are always carried, because the engine and the frontends
    /// read them before any module registers.
    pub fn from_resolved(resolved_settings: &ResolvedSettings, build_target: Option<&str>) -> Self {
        let mut baked_entries = BTreeMap::new();
        for (entry, values) in resolved_settings.entries() {
            if !is_host_entry(entry) && !resolved_settings.is_enabled(entry) {
                continue;
            }
            let baked_values: BTreeMap<String, BakedValue> = values
                .iter()
                .map(|(path, resolved)| (path.clone(), BakedValue::from(resolved)))
                .collect();
            if !baked_values.is_empty() {
                baked_entries.insert(entry.to_string(), baked_values);
            }
        }
        Self {
            build_target: build_target.map(str::to_string),
            entries: baked_entries,
        }
    }

    /// The payload's JSON text, as a bundle carries it.
    ///
    /// # Errors
    ///
    /// Returns a message when the values cannot be written. That takes a map
    /// key that is not a string, which a resolution never has.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self)
            .map_err(|error| format!("the settings do not serialize: {error}"))
    }

    /// Reads a bundle's payload.
    ///
    /// # Errors
    ///
    /// Returns a message naming the problem when the text is not a payload a
    /// build wrote.
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text)
            .map_err(|error| format!("the baked settings do not read: {error}"))
    }

    /// The resolution these values came from.
    ///
    /// The values were resolved by the build, so reading them back is a copy
    /// rather than a second resolution: no layer merges, and no default fills
    /// in a value the build did not write.
    pub fn to_resolved(&self) -> ResolvedSettings {
        let mut resolved = ResolvedSettings::default();
        for (entry, values) in &self.entries {
            for (path, baked) in values {
                resolved.set(
                    entry,
                    path,
                    ResolvedValue {
                        value: baked.value.clone(),
                        source: baked.source.clone(),
                    },
                );
            }
        }
        resolved
    }
}

// =============================================================================
// unknown_paths
// =============================================================================

/// The baked paths no declared schema holds, as `entry.path`, in order.
///
/// A build resolves against the index of every module it knows from source, so
/// a shipped build's own schemas are the narrower set: the modules it links.
/// A path left over - a module the project turned off, or a key a renamed
/// setting left behind - is what this reports, and what a build with
/// `host.strict_settings` refuses to start with.
///
/// The three host entries (`engine`, `host`, `editor`) are not reported: no
/// module declares them, their values reach the engine and the frontend before
/// the modules load, and the build already resolved them.
pub fn unknown_paths(
    resolved_settings: &ResolvedSettings,
    schemas: &[ModuleSettingsSchema],
) -> Vec<String> {
    let mut undeclared_paths = Vec::new();
    for (entry, values) in resolved_settings.entries() {
        let Some(schema) = schemas.iter().find(|schema| schema.module == entry) else {
            if super::project::is_host_entry(entry) {
                continue;
            }
            undeclared_paths.extend(values.keys().map(|path| format!("{entry}.{path}")));
            continue;
        };
        undeclared_paths.extend(
            values
                .keys()
                .filter(|path| schema.spec(path).is_none())
                .map(|path| format!("{entry}.{path}")),
        );
    }
    undeclared_paths
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::super::project::ENABLED_KEY;
    use super::super::project::{SettingDefault, SettingSpec};
    use super::*;

    /// A resolution holding exactly what the test wants, with no layers.
    fn resolution_from(
        entry_values: &[(&str, &str, SettingsValue, SettingSource)],
    ) -> ResolvedSettings {
        let mut resolution = ResolvedSettings::default();
        for (entry, path, setting_value, source) in entry_values {
            resolution.set(
                entry,
                path,
                ResolvedValue {
                    value: setting_value.clone(),
                    source: source.clone(),
                },
            );
        }
        resolution
    }

    #[test]
    fn a_baked_resolution_keeps_its_values_and_their_sources() {
        let resolution = resolution_from(&[
            (
                "pill_test",
                ENABLED_KEY,
                SettingsValue::Bool(true),
                SettingSource::Project,
            ),
            (
                "pill_test",
                "fixture.gain",
                SettingsValue::Float(1.5),
                SettingSource::Project,
            ),
            (
                "pill_test",
                "fixture.label",
                SettingsValue::Text("probe".to_string()),
                SettingSource::Target("standalone.probe".to_string()),
            ),
        ]);

        let baked = BakedSettings::from_resolved(&resolution, Some("standalone.probe"));
        let read_back =
            BakedSettings::from_json(&baked.to_json().expect("it writes")).expect("it reads");

        assert_eq!(read_back, baked);
        assert_eq!(read_back.build_target.as_deref(), Some("standalone.probe"));
        let restored = read_back.to_resolved();
        assert_eq!(
            restored.value("pill_test", "fixture.gain"),
            Some(&ResolvedValue {
                value: SettingsValue::Float(1.5),
                source: SettingSource::Project,
            })
        );
        assert_eq!(
            restored
                .value("pill_test", "fixture.label")
                .map(|resolved| resolved.source.clone()),
            Some(SettingSource::Target("standalone.probe".to_string())),
            "a value keeps the layer that set it"
        );
    }

    #[test]
    fn an_entry_the_build_does_not_run_is_left_out() {
        let resolution = resolution_from(&[
            (
                "pill_test",
                ENABLED_KEY,
                SettingsValue::Bool(true),
                SettingSource::Project,
            ),
            (
                "pill_test",
                "fixture.gain",
                SettingsValue::Float(1.5),
                SettingSource::Project,
            ),
            (
                "pill_software_renderer",
                ENABLED_KEY,
                SettingsValue::Bool(false),
                SettingSource::Default,
            ),
            (
                "pill_software_renderer",
                "tiers",
                SettingsValue::List(Vec::new()),
                SettingSource::Default,
            ),
            (
                "engine",
                "debug_draw",
                SettingsValue::Bool(false),
                SettingSource::Default,
            ),
        ]);

        let baked = BakedSettings::from_resolved(&resolution, None);

        assert!(baked.entries.contains_key("pill_test"));
        assert!(
            !baked.entries.contains_key("pill_software_renderer"),
            "a module the project turned off is not baked"
        );
        assert!(
            baked.entries.contains_key("engine"),
            "the entries the host reads itself are always carried"
        );
    }

    #[test]
    fn a_path_no_schema_holds_is_reported() {
        let resolution = resolution_from(&[
            (
                "pill_test",
                ENABLED_KEY,
                SettingsValue::Bool(true),
                SettingSource::Project,
            ),
            (
                "pill_test",
                "fixture.gain",
                SettingsValue::Float(1.5),
                SettingSource::Project,
            ),
            (
                "pill_test",
                "fixture.rename_me",
                SettingsValue::Bool(true),
                SettingSource::Project,
            ),
            (
                "engine",
                "debug_draw",
                SettingsValue::Bool(true),
                SettingSource::Project,
            ),
        ]);
        const SCHEMA_SETTINGS: [SettingSpec; 2] = [
            SettingSpec::enabled(),
            SettingSpec::new(
                "fixture",
                "gain",
                SettingDefault::Float(1.0),
                "How loud the fixture is.",
            ),
        ];
        const SCHEMA: ModuleSettingsSchema =
            ModuleSettingsSchema::new("pill_test", &SCHEMA_SETTINGS);
        let schemas = [SCHEMA];

        assert_eq!(
            unknown_paths(&resolution, &schemas),
            vec!["pill_test.fixture.rename_me".to_string()]
        );
    }
}
