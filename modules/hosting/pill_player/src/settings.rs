//! The settings a shipped build carries, applied once its modules have
//! registered.
//!
//! # Responsibilities
//!
//! - Read the resolution a bundle baked ([`apply`]), and the `engine` values
//!   a frontend applies itself ([`baked_engine_settings`]).
//! - Say what a build starts with, and where each value came from.
//! - Refuse a value the linked build does not declare when the project asked
//!   for `host.strict_settings`, and warn about it otherwise.
//! - Give every registered manager its values, through the same call the
//!   development host makes.
//!
//! # Design
//!
//! A shipped build has no `project_settings.yaml`. The project's settings were
//! resolved when it was built, and the resolution travels in the binary as
//! JSON. The values are applied after the static modules register, because a
//! module's settings schema exists only once its code is linked in. The
//! development host applies its settings at the same point, in a second
//! resolution.
//!
//! This module only applies values: the build's resolver already merged the
//! layers and filled in every default. The one question left at startup is
//! whether every value belongs to this build. A value can belong to a module
//! the project turned off, or to a setting that has since been renamed.
//! `host.strict_settings` decides whether such a value stops the startup or
//! only produces a warning.

// External crates
use pill_core::error::{ConfigError, HostError};
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info, warn};
use pill_engine::settings::{unknown_paths, BakedSettings, SettingsOutcome};
use pill_engine::Engine;

// Current crate
use crate::EngineSettings;

// =============================================================================
// Applying
// =============================================================================

/// Applies the settings a bundle baked, or logs that the build carried none.
///
/// A build that carries `None` starts every module at its declared defaults,
/// and the log says so. That happens when the bundle was generated without a
/// resolved-settings payload.
///
/// # Errors
///
/// Returns [`ConfigError::InvalidSettings`] when the text does not read as the
/// JSON a build writes, or when the project asked for strict settings and a
/// baked value is one the linked build does not declare.
pub(crate) fn apply(
    engine: &mut Engine,
    baked_settings_json: Option<&str>,
) -> Result<(), HostError> {
    // Step 1: A build with no baked settings keeps every module's declared
    // defaults.
    let Some(baked_settings_json) = baked_settings_json else {
        info!(
            target: telemetry_target::LINK,
            "[settings] this build carries no resolved settings; every module starts at its declared defaults"
        );
        return Ok(());
    };
    // Step 2: Read the resolution the build wrote, and find the values the
    // linked modules do not declare.
    let baked_settings = BakedSettings::from_json(baked_settings_json).map_err(|parse_error| {
        HostError::Config(ConfigError::InvalidSettings {
            path: "the settings this build baked".to_string(),
            details: parse_error,
        })
    })?;
    let resolved_settings = baked_settings.to_resolved();
    let strict_settings_enabled = resolved_settings.boolean("host", "strict_settings", false);
    let module_settings_schemas = engine.module_settings_schemas();
    let unknown_setting_paths = unknown_paths(&resolved_settings, &module_settings_schemas);
    if !unknown_setting_paths.is_empty() {
        if strict_settings_enabled {
            return Err(HostError::Config(ConfigError::InvalidSettings {
                path: "the settings this build baked".to_string(),
                details: format!(
                    "`host.strict_settings` is on and these settings belong to nothing this \
                     build links: {}",
                    unknown_setting_paths.join(", ")
                ),
            }));
        }
        for setting_path in &unknown_setting_paths {
            warn!(
                target: telemetry_target::ENGINE,
                setting = setting_path.as_str(),
                "a baked setting belongs to no module this build links"
            );
        }
    }
    // Step 3: Say which values override their defaults and which layer set
    // each one, then give every module its values.
    for (setting_path, resolved_value) in resolved_settings.non_default_values() {
        info!(
            target: telemetry_target::ENGINE,
            setting = setting_path.as_str(),
            value = resolved_value.value.describe().as_str(),
            source = resolved_value.source.describe().as_str(),
            "a setting overrides its default"
        );
    }
    for (module_name, settings_outcome) in engine.apply_resolved_settings(&resolved_settings) {
        match settings_outcome {
            SettingsOutcome::Applied => debug!(
                target: telemetry_target::LINK,
                module = module_name,
                "[settings] applied a module's declared settings"
            ),
            SettingsOutcome::Refused => warn!(
                target: telemetry_target::LINK,
                module = module_name,
                "[settings] refused a module's declared settings; the module keeps the values it has"
            ),
        }
    }
    Ok(())
}

/// The `engine` values a frontend applies itself, read from the resolution a
/// bundle baked.
///
/// A build that carries no resolution, or one that does not read, gets the
/// defaults. [`apply`] reports a resolution that does not read, a moment
/// later, as the configuration error it is.
pub(crate) fn baked_engine_settings(baked_settings_json: Option<&str>) -> EngineSettings {
    baked_settings_json
        .and_then(|baked_settings_json| BakedSettings::from_json(baked_settings_json).ok())
        .map(|baked_settings| EngineSettings::from_resolved(&baked_settings.to_resolved()))
        .unwrap_or_default()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    // The `#[resource]` attribute the manager declaration below uses.
    use pill_engine::resource;

    /// A manager and the settings it reads, as a linked module declares them.
    #[derive(Clone, Debug, pill_engine::PillSettings)]
    #[pill(module = "pill_fixture", group = "experiment")]
    struct ProbeSettings {
        /// A bounded whole number.
        #[pill(default = 4, min = 1, max = 8, description = "How loud the probe is.")]
        gain: u32,
    }

    #[resource]
    #[derive(Debug, Default)]
    struct ProbeManager {
        /// The applied gain.
        gain: u32,
    }

    impl pill_engine::ModuleSettings for ProbeManager {
        type Values = ProbeSettings;

        fn apply_settings(&mut self, values: &ProbeSettings) -> SettingsOutcome {
            self.gain = values.gain;
            SettingsOutcome::Applied
        }
    }

    fn engine_with_probe_manager() -> Engine {
        let mut engine = Engine::new();
        pill_engine::register_settings::<ProbeManager>(&mut engine);
        engine.world_mut().insert_resource(ProbeManager::default());
        engine
    }

    fn baked_settings_json(gain: u32, strict_settings_enabled: bool) -> String {
        format!(
            "{{\"entries\":{{\"pill_fixture\":{{\"experiment.gain\":{{\"value\":{{\"integer\":{gain}}},\"source\":\"project\"}}}},\"host\":{{\"strict_settings\":{{\"value\":{{\"bool\":{strict_settings_enabled}}},\"source\":\"project\"}}}}}}}}"
        )
    }

    #[test]
    fn a_baked_value_reaches_its_manager() {
        let mut engine = engine_with_probe_manager();

        apply(&mut engine, Some(&baked_settings_json(6, false))).expect("the settings apply");

        assert_eq!(
            engine
                .world_mut()
                .get_resource_mut::<ProbeManager>()
                .expect("the manager is live")
                .gain,
            6
        );
    }

    #[test]
    fn a_strict_build_refuses_a_value_it_does_not_declare() {
        let mut engine = engine_with_probe_manager();
        let undeclared_settings_json = "{\"entries\":{\"pill_fixture\":{\"experiment.rename_me\":{\"value\":{\"bool\":true},\"source\":\"project\"}},\"host\":{\"strict_settings\":{\"value\":{\"bool\":true},\"source\":\"project\"}}}}";

        let refusal_error = apply(&mut engine, Some(undeclared_settings_json))
            .expect_err("a strict build refuses it");

        assert!(
            refusal_error
                .to_string()
                .contains("pill_fixture.experiment.rename_me"),
            "{refusal_error}"
        );
    }

    #[test]
    fn a_build_without_settings_keeps_the_declared_defaults() {
        let mut engine = engine_with_probe_manager();

        apply(&mut engine, None).expect("nothing to apply");

        assert_eq!(
            engine
                .world_mut()
                .get_resource_mut::<ProbeManager>()
                .expect("the manager is live")
                .gain,
            0
        );
    }
}
