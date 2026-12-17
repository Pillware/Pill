//! Application telemetry bootstrap for every frontend.
//!
//! # Responsibilities
//!
//! - Install the shared [`pill_core::telemetry`] subscriber stack with the
//!   default engine filter: the terminal lane, an optional rolling file, an
//!   optional console capture ring and optional Tracy.
//! - Apply a project's logging settings - the `logging:` section of its
//!   `project_settings.yaml` - over those defaults once the project is known
//!   ([`apply_logging_settings`]).
//! - Install the shared metrics recorder when the `metrics` feature is on.
//! - Report a frontend failure with its whole cause chain ([`report_failure`]).
//! - Run the start-up every game frontend shares: the report handler, the
//!   telemetry stack with the `ECS_LOG_DIR` file lane
//!   ([`init_frontend_telemetry`]), and the one report a run's final failure
//!   becomes ([`run_failure_report`]).
//!
//! # Design
//!
//! Every executable links this crate, so this is the one telemetry entry point
//! that all frontends share.
//!
//! Terminal and file verbosity are set independently of Tracy. `profile::*`
//! spans reach Tracy only when the `profiling` feature is active, and the
//! Tracy filter never looks at a terminal log level.
//!
//! Telemetry starts before the project's settings are read, so nothing logged
//! while finding the project is lost. The settings are applied afterwards and
//! replace the filters in place. They arrive as [`LoggingSettings`], already
//! checked: this crate reads no YAML, so the development host parses the
//! settings file and a shipping bundle carries the same values as text.
//!
//! A frontend that keeps its logs somewhere else passes that directory to
//! [`init_telemetry`] or [`init_telemetry_with_capture`] instead of reading
//! `ECS_LOG_DIR`; the web frontend passes `None` because it has no filesystem.

// Standard library
use std::path::PathBuf;
use std::sync::OnceLock;

// External crates
use pill_core::telemetry::{
    set_show_source_location, set_timestamp_format, telemetry_target, LoggingConfig,
    TelemetryBuilder, TelemetryError, TelemetryHandles, TimestampFormat, DEV_LOG_TARGET,
};
use pill_core::utils::format_error_chain;
use tracing::level_filters::LevelFilter;

// =============================================================================
// Constants
// =============================================================================

/// The environment variable naming the directory a game frontend's rolling log
/// file is written to.
const LOG_DIRECTORY_ENVIRONMENT_VARIABLE: &str = "ECS_LOG_DIR";

// =============================================================================
// Shared State
// =============================================================================

/// The handles of the installed stack. Kept here so a project's settings can
/// reload the stack's filters after [`init_telemetry`] returns.
static TELEMETRY_HANDLES: OnceLock<TelemetryHandles> = OnceLock::new();

// =============================================================================
// LoggingSettings
// =============================================================================

/// A project's logging settings, taken from the `logging:` section of the
/// project's `project_settings.yaml`. [`Self::from_text`] checks them.
///
/// ```yaml
/// logging:
///   level: info                 # every target, replacing the engine's defaults
///   timestamp: date_time        # time (default) or date_time
///   source_location: true       # end lines with file:line (default false)
///   force_all_logs: true        # every line, whatever its level (default false)
///   targets:                    # per target, applied last
///     engine::rendering: info
///     wgpu: error
/// ```
///
/// Every key is optional, and an absent section leaves the engine's defaults
/// as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoggingSettings {
    /// One level for every target, replacing the engine's per-target defaults.
    /// The `wgpu` and `naga` dependency filters stay at `warn` unless this
    /// level is quieter or a target override names them.
    pub level: Option<LevelFilter>,
    /// How each line writes its local time: `[hh:mm:ss:mmm]` by default, or
    /// `[dd.mm.yyyy hh:mm:ss:mmm]`.
    pub timestamp: Option<TimestampFormat>,
    /// Whether each line ends with the `file:line` that emitted it, in dark
    /// gray. Off unless the settings turn it on.
    pub source_location: Option<bool>,
    /// Whether every log is shown, at every level, on every target. On, it
    /// replaces the whole filter: [`Self::level`], [`Self::targets`] and the
    /// engine's own levels are ignored. Lines a dependency writes through the
    /// `log` bridge stay at warnings either way.
    pub force_all_logs: bool,
    /// Per-target levels, applied after [`Self::level`], in the order given.
    /// Each target is a `tracing` target or the start of one, so `engine`
    /// also matches `engine::rendering`.
    pub targets: Vec<(String, LevelFilter)>,
}

impl LoggingSettings {
    /// Reads one level from its name: `off`, `error`, `warn`, `info`, `debug`
    /// or `trace`, in any case.
    ///
    /// # Errors
    ///
    /// Returns a message naming the accepted values for anything else.
    ///
    /// Private because both host types build their settings through
    /// [`Self::from_text`], so the check lives in one place.
    fn parse_level(level_name: &str) -> Result<LevelFilter, String> {
        match level_name.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(LevelFilter::OFF),
            "error" => Ok(LevelFilter::ERROR),
            "warn" => Ok(LevelFilter::WARN),
            "info" => Ok(LevelFilter::INFO),
            "debug" => Ok(LevelFilter::DEBUG),
            "trace" => Ok(LevelFilter::TRACE),
            _ => Err(format!(
                "`{level_name}` is not a log level; use off, error, warn, info, debug or trace"
            )),
        }
    }

    /// Checks that a target name uses only letters, digits and the `_`, `-`,
    /// `.`, `:` characters a `tracing` target allows.
    ///
    /// # Errors
    ///
    /// Returns a message naming the target when it holds anything else - a
    /// `=`, a `,`, a space - which would otherwise change what the filter
    /// directive means.
    ///
    /// Private so the check is written once, like [`Self::parse_level`].
    fn check_target(target: &str) -> Result<(), String> {
        let valid = !target.is_empty()
            && target
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "_-.:".contains(character));
        if valid {
            Ok(())
        } else {
            Err(format!(
                "`{target}` is not a log target; use names like `engine::rendering` or `wgpu`"
            ))
        }
    }

    /// Builds the settings from the text a bundle or a project file carries.
    ///
    /// The development host and a shipping bundle both convert here: the
    /// bundle passes the strings compiled into it, and the development host
    /// passes the values it read from YAML. Both refuse a level or a target
    /// that cannot be read, with the same message.
    ///
    /// # Errors
    ///
    /// Returns the message of the first level, timestamp format or target that
    /// cannot be read. A bad level inside a target override is prefixed with
    /// that target, so the message says which entry to fix.
    pub fn from_text(
        level: Option<&str>,
        timestamp: Option<&str>,
        source_location: Option<bool>,
        force_all_logs: bool,
        targets: &[(&str, &str)],
    ) -> Result<Self, String> {
        let level = level.map(Self::parse_level).transpose()?;
        let timestamp = timestamp.map(TimestampFormat::parse).transpose()?;
        let targets = targets
            .iter()
            .map(|(target, level)| {
                Self::check_target(target)?;
                let level =
                    Self::parse_level(level).map_err(|error| format!("{target}: {error}"))?;
                Ok((target.to_string(), level))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            level,
            timestamp,
            source_location,
            force_all_logs,
            targets,
        })
    }

    /// Layers these settings over `defaults`.
    fn apply_to(&self, defaults: LoggingConfig) -> LoggingConfig {
        // Nothing is filtered, so every level the engine's own directives and
        // the crate levels of a run would drop is shown too.
        if self.force_all_logs {
            return LoggingConfig::unfiltered();
        }
        let mut logging_config = match self.level {
            // One level for everything. The project is replacing the engine's
            // per-target defaults, so they are dropped. The dependency filters
            // stay, because their debug output is noise whatever the engine's
            // level is.
            Some(level) => {
                let dependency_level = level.min(LevelFilter::WARN);
                LoggingConfig::new()
                    .with_baseline(level)
                    .with_directive("wgpu", dependency_level)
                    .with_directive("naga", dependency_level)
            }
            None => defaults,
        };
        for (target, level) in &self.targets {
            logging_config = logging_config.with_directive(target.clone(), *level);
        }
        logging_config
    }
}

/// Returns the terminal lane's filter before any project settings.
fn terminal_defaults() -> LoggingConfig {
    LoggingConfig::default_engine()
}

/// Returns the file lane's filter before any project settings: the engine's,
/// with the developer scratch logs (`engine::dev`) off and the rendering
/// target at `debug`.
fn file_defaults() -> LoggingConfig {
    LoggingConfig::default_engine()
        .with_directive(DEV_LOG_TARGET, LevelFilter::OFF)
        .with_directive(telemetry_target::RENDERING, LevelFilter::DEBUG)
}

/// Adds the levels of the crates a run loads to `defaults`: every module at
/// `warn`, and the project's own crate at `info`.
///
/// A line that names no target is logged under its crate's module path, so a
/// crate's name selects it. The project's directive comes last because a
/// directive matches by prefix: a module named `track` would otherwise also
/// quiet a project named `track_racer`, and the longer name wins.
fn add_crate_levels(
    defaults: LoggingConfig,
    module_names: &[&str],
    project_name: &str,
) -> LoggingConfig {
    // A crate's module path spells the `-` of its package name as `_`.
    let build_crate_target = |package_name: &str| package_name.trim().replace('-', "_");
    module_names
        .iter()
        .fold(defaults, |logging_config, module_name| {
            logging_config.with_directive(build_crate_target(module_name), LevelFilter::WARN)
        })
        .with_directive(build_crate_target(project_name), LevelFilter::INFO)
}

// =============================================================================
// Free Functions
// =============================================================================

/// Installs the engine telemetry stack and returns its reload handles.
///
/// The terminal lane uses the default engine filter. When
/// `file_log_directory` is given, the stack also writes a rolling log file
/// there. That lane uses the engine's filter with the developer logs
/// (`engine::dev`) off and the rendering target at `debug`. Both lanes can be
/// given a new filter while the process runs, through the returned handles.
///
/// With the `profiling` feature on, `profile::*` spans go to Tracy through a
/// filter of their own. `profiling-fine` also sends the fine-grained scopes.
///
/// The stack installs once per process. A later call returns the first
/// install's handles instead of installing a second subscriber.
///
/// # Errors
///
/// Returns [`TelemetryError::InstallFailed`] when the log file cannot be
/// opened. The message is cached, so every later call repeats it.
pub fn init_telemetry(
    file_log_directory: Option<PathBuf>,
) -> Result<TelemetryHandles, TelemetryError> {
    init_telemetry_with_capture(file_log_directory, None)
}

/// Installs the telemetry stack like [`init_telemetry`], plus an optional
/// in-process capture ring.
///
/// The editor's console panel reads the ring. Passing `None` installs the
/// stack without a capture lane.
///
/// # Errors
///
/// Same as [`init_telemetry`].
pub fn init_telemetry_with_capture(
    file_log_directory: Option<PathBuf>,
    capture: Option<pill_core::telemetry::capture::LogBuffer>,
) -> Result<TelemetryHandles, TelemetryError> {
    let mut builder = TelemetryBuilder::new().with_logging_config(terminal_defaults());

    // Step 1: add the console's capture ring when one was supplied, a rolling
    // file lane when a log directory was given, and Tracy when the `profiling`
    // feature is active.
    if let Some(buffer) = capture {
        builder = builder.with_capture(buffer);
    }
    if let Some(directory) = file_log_directory {
        builder = builder.with_file_output(file_defaults(), directory);
    }
    #[cfg(feature = "profiling")]
    {
        builder = builder.with_tracy(true);
        #[cfg(feature = "profiling-fine")]
        {
            builder = builder.with_fine_profiling(true);
        }
    }

    // Step 2: install the stack and keep the handles the project's settings
    // reload through.
    let handles = builder.init()?;
    let _ = TELEMETRY_HANDLES.set(handles.clone());

    // Step 3: start the environment capture sinks in every build.
    let _ = pill_core::capture::install_from_environment();
    #[cfg(feature = "metrics")]
    {
        // The recorder is process-wide, so the engine and host share one
        // store. The result is ignored because a foreign recorder that is
        // already installed wins by design.
        let _ = pill_core::metrics::install_metrics();
    }

    Ok(handles)
}

/// Applies a project's logging settings to the installed stack, both lanes.
///
/// Called once the project is known, after [`init_telemetry`].
/// `module_names` are the packages of the modules the run loads: they log
/// warnings by default, while `project_name`, the project's own package, logs
/// at `info`. The settings' level and targets apply over those defaults.
/// Without an installed stack there is nothing to reload, which is not an
/// error.
///
/// # Errors
///
/// Returns [`TelemetryError::Reload`] when a filter cannot be replaced; the
/// previous filter stays active.
pub fn apply_logging_settings(
    logging_settings: &LoggingSettings,
    module_names: &[&str],
    project_name: &str,
) -> Result<(), TelemetryError> {
    // Step 1: apply the process-wide settings - the timestamp format and the
    // source location. They live in `pill_core` rather than in a filter, so
    // they take effect even without an installed stack.
    if let Some(timestamp) = logging_settings.timestamp {
        set_timestamp_format(timestamp);
    }
    if let Some(show) = logging_settings.source_location {
        set_show_source_location(show);
    }

    // Step 2: reload both lanes. There is nothing to do when no stack is
    // installed.
    let Some(handles) = TELEMETRY_HANDLES.get() else {
        return Ok(());
    };
    let build_lane_config = |defaults: LoggingConfig| {
        logging_settings.apply_to(add_crate_levels(defaults, module_names, project_name))
    };
    handles.reload_logging_config(&build_lane_config(terminal_defaults()))?;
    handles.reload_file_config(&build_lane_config(file_defaults()))
}

/// Reports a frontend failure to the engine's log, with its whole cause chain.
///
/// A frontend reports a failure where it happens instead of only passing it
/// back. When a development run ends, its module images are unmapped, so a
/// report made after that may never reach the console. `failed_operation`
/// names the operation that failed. The cause chain names the reason, since
/// the outer message names only the operation.
pub fn report_failure(failed_operation: &str, error: &(dyn std::error::Error + 'static)) {
    let cause_chain = format_error_chain(error);
    pill_core::error!(
        target: telemetry_target::ENGINE,
        error = %cause_chain,
        "{} failed",
        failed_operation
    );
}

/// Installs the telemetry stack a game frontend runs on.
///
/// Terminal logging is always on. When `ECS_LOG_DIR` names a directory, the
/// log is also written to a rolling file there. The variable is read here, so
/// the game frontends share one definition of it.
///
/// Setup is best-effort: the caller decides what to print when it fails,
/// because the message says the logger itself did not start.
///
/// # Errors
///
/// Same as [`init_telemetry`].
pub fn init_frontend_telemetry() -> Result<TelemetryHandles, TelemetryError> {
    let file_log_directory =
        std::env::var_os(LOG_DIRECTORY_ENVIRONMENT_VARIABLE).map(PathBuf::from);
    init_telemetry(file_log_directory)
}

/// Installs the engine report handler as `miette`'s process-wide hook.
///
/// Call it once, at a frontend's top-level reporting boundary, before anything
/// can fail: the hook is what prints a [`miette::Report`] in the engine's
/// terminal styling.
pub fn install_report_handler() {
    pill_core::error::install_engine_report_handler();
}

/// Reports the failure that ended a run, and turns it into the one styled
/// report.
///
/// The failure is logged first, so it appears inside whatever spans were
/// active and in the log files next to the run's other messages. The returned
/// report keeps the error's own code, help, labels and cause chain.
pub fn run_failure_report<E>(error: E) -> miette::Report
where
    E: pill_core::error::EngineMessage
        + miette::Diagnostic
        + std::fmt::Display
        + Send
        + Sync
        + 'static,
{
    pill_core::error!(
        target: telemetry_target::ENGINE,
        error = %error,
        "host terminated with an error"
    );
    pill_core::error::engine_report(error)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_read_by_name_in_any_case() {
        assert_eq!(LoggingSettings::parse_level("Info"), Ok(LevelFilter::INFO));
        assert_eq!(LoggingSettings::parse_level(" off "), Ok(LevelFilter::OFF));
        assert!(LoggingSettings::parse_level("verbose").is_err());
    }

    #[test]
    fn a_target_with_filter_syntax_in_it_is_refused() {
        assert!(LoggingSettings::check_target("engine::rendering").is_ok());
        assert!(LoggingSettings::check_target("engine=debug").is_err());
        assert!(LoggingSettings::check_target("a,b").is_err());
        assert!(LoggingSettings::check_target("").is_err());
    }

    /// A target override replaces the engine's default for that target.
    #[test]
    fn a_target_override_replaces_the_engine_default() {
        let logging_settings =
            LoggingSettings::from_text(None, None, None, false, &[("engine::rendering", "debug")])
                .unwrap();

        let rendered_targets = format!(
            "{}",
            logging_settings
                .apply_to(terminal_defaults())
                .build_targets()
        );

        assert!(
            rendered_targets.contains("engine::rendering=debug"),
            "{rendered_targets}"
        );
        assert!(
            !rendered_targets.contains("engine::rendering=warn"),
            "{rendered_targets}"
        );
        assert!(
            rendered_targets.contains("engine::hot_reload=info"),
            "{rendered_targets}"
        );
    }

    /// A loaded module logs warnings, the project logs at `info` even when a
    /// module's name starts its own, and a target override wins over both.
    #[test]
    fn modules_log_warnings_and_the_project_logs_info() {
        let build_filter = |logging_settings: &LoggingSettings| {
            logging_settings
                .apply_to(add_crate_levels(
                    terminal_defaults(),
                    &["pill-audio", "track"],
                    "track_racer",
                ))
                .build_targets()
        };

        let default_filter = build_filter(&LoggingSettings::default());
        for module_target in ["pill_audio::mixer", "track::rail"] {
            assert!(default_filter.would_enable(module_target, &tracing::Level::WARN));
            assert!(!default_filter.would_enable(module_target, &tracing::Level::INFO));
        }
        assert!(default_filter.would_enable("track_racer::car", &tracing::Level::INFO));

        let logging_settings =
            LoggingSettings::from_text(None, None, None, false, &[("pill_audio", "debug")])
                .unwrap();
        assert!(build_filter(&logging_settings)
            .would_enable("pill_audio::mixer", &tracing::Level::DEBUG));
    }

    /// One level replaces every per-target default, but keeps the dependencies
    /// at `warn`.
    #[test]
    fn a_level_replaces_every_engine_default() {
        let logging_settings =
            LoggingSettings::from_text(Some("debug"), None, None, false, &[]).unwrap();

        let terminal_filter = logging_settings
            .apply_to(terminal_defaults())
            .build_targets();

        assert!(terminal_filter.would_enable("engine::rendering", &tracing::Level::DEBUG));
        assert!(!terminal_filter.would_enable("wgpu", &tracing::Level::INFO));
        assert!(terminal_filter.would_enable("wgpu", &tracing::Level::WARN));
    }

    /// `force_all_logs` drops every level: the engine's defaults, the loaded
    /// crates' levels and the settings' own `level` and `targets`.
    #[test]
    fn force_all_logs_shows_every_level_on_every_target() {
        let logging_settings =
            LoggingSettings::from_text(Some("warn"), None, None, true, &[("wgpu", "off")]).unwrap();

        let terminal_filter = logging_settings
            .apply_to(add_crate_levels(
                terminal_defaults(),
                &["pill-audio"],
                "track_racer",
            ))
            .build_targets();

        for target in [
            telemetry_target::EDITOR,
            telemetry_target::HOT_RELOAD,
            "pill_audio::mixer",
            "track_racer::car",
            "wgpu",
        ] {
            assert!(
                terminal_filter.would_enable(target, &tracing::Level::TRACE),
                "{target}"
            );
        }
    }

    #[test]
    fn bundle_text_with_a_bad_level_is_refused() {
        assert!(LoggingSettings::from_text(Some("loud"), None, None, false, &[]).is_err());
        // The message names the target whose level could not be read.
        let error_message =
            LoggingSettings::from_text(None, None, None, false, &[("wgpu", "loud")])
                .expect_err("a bad target level is refused");
        assert!(error_message.starts_with("wgpu: "), "{error_message}");
        assert!(LoggingSettings::from_text(None, Some("unix"), None, false, &[]).is_err());
    }

    #[test]
    fn bundle_text_reads_the_timestamp_format() {
        let logging_settings =
            LoggingSettings::from_text(None, Some("time"), None, false, &[]).unwrap();

        assert_eq!(logging_settings.timestamp, Some(TimestampFormat::Time));
    }

    /// The report a run's failure becomes carries the failure's own message,
    /// not a summary of it.
    #[test]
    fn the_run_failure_report_names_the_leaf_message() {
        let failure =
            pill_core::error::HostError::from(pill_core::error::ConfigError::EmptyModuleName);

        let report = run_failure_report(failure);

        assert!(
            format!("{report}").contains("module name must not be empty"),
            "{report}"
        );
    }
}
