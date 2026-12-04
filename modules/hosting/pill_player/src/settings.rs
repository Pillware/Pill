//! The settings a shipped build carries, applied once its modules have
//! registered.
//!
//! # Responsibilities
//!
//! - Read the resolution a bundle baked ([`apply`]).
//! - Say what a build starts with, and where each value came from.
//! - Refuse a value the linked build does not declare when the project asked
//!   for `host.strict_settings`, and warn about it otherwise.
//! - Hand every registered manager its values, through the same call the
//!   development host makes.
//!
//! # Design
//!
//! A shipped build has no `project_settings.yaml`: the project's settings were
//! resolved when it was built, and the resolution travels in the binary as JSON.
//! The values are applied after the static modules register, because a module's
//! schema exists only once its code is in the image - the same order the
//! development host's second resolution runs in.
//!
//! Applying is the whole of it: the values were resolved by the one resolver, so
//! nothing here merges layers or fills in a default. What a startup still has to
//! decide is whether every value belongs to the build - a module the project
//! turned off, or a key a renamed setting left behind - and that is what
//! `host.strict_settings` makes fatal or merely noisy.

// External crates
use pill_core::error::{ConfigError, HostError};
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use pill_engine::settings::{unknown_paths, BakedSettings, SettingsOutcome};
use pill_engine::Engine;

// =============================================================================
// Applying
// =============================================================================

/// Applies the settings a bundle baked, or says that it carried none.
///
/// A build that carries `None` - a browser page built as a development preview,
/// or a bundle generated before builds baked their settings - starts every
/// module at its declared defaults, and the log says so.
///
/// # Errors
///
/// Returns [`ConfigError::InvalidSettings`] when the project asked for strict
/// settings and a baked value is one the linked build does not declare.
pub(crate) fn apply(engine: &mut Engine, text: Option<&str>) -> Result<(), HostError> {
    let Some(text) = text else {
        info!(
            target: telemetry_target::LINK,
            "[settings] this build carries no resolved settings; every module starts at its declared defaults"
        );
        return Ok(());
    };
    let baked = BakedSettings::from_json(text).map_err(|details| {
        HostError::Config(ConfigError::InvalidSettings {
            path: "the settings this build baked".to_string(),
            details,
        })
    })?;
    let resolved = baked.to_resolved();
    let strict = resolved.boolean("host", "strict_settings", false);
    let schemas = engine.module_settings_schemas();
    let unknown = unknown_paths(&resolved, &schemas);
    if !unknown.is_empty() {
        if strict {
            return Err(HostError::Config(ConfigError::InvalidSettings {
                path: "the settings this build baked".to_string(),
                details: format!(
                    "`host.strict_settings` is on and these settings belong to nothing this \
                     build links: {}",
                    unknown.join(", ")
                ),
            }));
        }
        for path in &unknown {
            warn!(
                target: telemetry_target::ENGINE,
                setting = path.as_str(),
                "a baked setting belongs to no module this build links"
            );
        }
    }
    for (path, value) in resolved.non_default_values() {
        info!(
            target: telemetry_target::ENGINE,
            setting = path.as_str(),
            value = value.value.describe().as_str(),
            source = value.source.describe().as_str(),
            "a setting overrides its default"
        );
    }
    for (module, outcome) in engine.apply_resolved_settings(&resolved) {
        match outcome {
            SettingsOutcome::Applied => info!(
                target: telemetry_target::LINK,
                module,
                "[settings] applied a module's declared settings"
            ),
            SettingsOutcome::Refused => warn!(
                target: telemetry_target::LINK,
                module,
                "[settings] refused a module's declared settings; the module keeps the values it has"
            ),
        }
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    // Attributes and derives the declaration above uses.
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

    fn engine_with_manager() -> Engine {
        let mut engine = Engine::new();
        pill_engine::register_settings::<ProbeManager>(&mut engine);
        engine.world_mut().insert_resource(ProbeManager::default());
        engine
    }

    fn payload(gain: u32, strict: bool) -> String {
        format!(
            "{{\"entries\":{{\"pill_fixture\":{{\"experiment.gain\":{{\"value\":{{\"integer\":{gain}}},\"source\":\"project\"}}}},\"host\":{{\"strict_settings\":{{\"value\":{{\"bool\":{strict}}},\"source\":\"project\"}}}}}}}}"
        )
    }

    #[test]
    fn a_baked_value_reaches_its_manager() {
        let mut engine = engine_with_manager();

        apply(&mut engine, Some(&payload(6, false))).expect("the settings apply");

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
        let mut engine = engine_with_manager();
        let text = "{\"entries\":{\"pill_fixture\":{\"experiment.rename_me\":{\"value\":{\"bool\":true},\"source\":\"project\"}},\"host\":{\"strict_settings\":{\"value\":{\"bool\":true},\"source\":\"project\"}}}}";

        let refused = apply(&mut engine, Some(text)).expect_err("a strict build refuses it");

        assert!(
            refused
                .to_string()
                .contains("pill_fixture.experiment.rename_me"),
            "{refused}"
        );
    }

    #[test]
    fn a_build_without_settings_keeps_the_declared_defaults() {
        let mut engine = engine_with_manager();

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
