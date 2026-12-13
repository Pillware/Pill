//! The `pill_settings` command line: the settings index, and one project's
//! settings resolved.
//!
//! # Responsibilities
//!
//! - `list` prints every key a project's settings file accepts, as the
//!   documented YAML list.
//! - `resolve` prints one project's resolved values with the source each came
//!   from, as text or as JSON.
//! - `baked` prints that resolution as the JSON a shipping bundle carries.
//! - `software_renderer_config` prints the software renderer config one build draws with, as JSON.
//! - Finds the checkout it reads from, so the tool runs from any folder.
//!
//! # Design
//!
//! The tool is a thin command line over the library: `list` renders the index,
//! and `resolve` hands the engine's own resolution the documents a project
//! wrote. A caller that needs a value in its own code links the library
//! instead of starting this binary, so the tool holds no settings logic of its
//! own.

// Standard library
use std::path::{Path, PathBuf};
use std::process::ExitCode;

// External crates
use pill_engine_core::{BakedSettings, BuildTargetId, SettingsValue};

// Current crate
use pill_settings::index::SettingsIndex;
use pill_settings::list;
use pill_settings::resolve::{
    require_project, resolve_project, software_renderer_config_json, Resolution, ResolveRequest,
};

// =============================================================================
// Usage
// =============================================================================

/// The help text: the commands the tool takes, the options each one accepts,
/// and what each one prints.
const USAGE: &str = "\
usage:
  pill_settings list
  pill_settings resolve --project <dir> [--build-target <frontend>[.<name>]] [--local] [--json]
  pill_settings baked --project <dir> [--build-target <frontend>[.<name>]] [--local]
  pill_settings software_renderer_config --project <dir> --build-target <frontend>[.<name>] [--local]

`list` prints every setting a project's settings file accepts, with its default.
`resolve` prints one project's resolved values and where each came from;
`--build-target` resolves the build that target describes, and without it the
base documents are read, which is what a development run sees.
`baked` prints that resolution as the JSON a shipping bundle carries, and fails
when the resolution reported anything a shipped build must not ship with.
`software_renderer_config` prints that build's software renderer config as JSON, in the shape the bundle's
literal and the capability check read; a build that names no embedded device config has none.";

// =============================================================================
// Arguments
// =============================================================================

/// The command and the options one command line named.
#[derive(Debug, Default, PartialEq, Eq)]
struct Arguments {
    command: String,
    project_directory: Option<PathBuf>,
    build_target: Option<String>,
    read_local: bool,
    as_json: bool,
}

impl Arguments {
    /// Reads the options out of a command line, then checks them against its
    /// command.
    ///
    /// # Errors
    ///
    /// Returns a message when the command line holds no command; when
    /// `--project` or `--build-target` has no value after it; when an option
    /// the tool does not take appears; when `list` is given a project, a build
    /// target or `--local`; when `resolve`, `baked` or `software_renderer_config` has no
    /// `--project`; or when the first word is not a command.
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let Some(command) = arguments.first() else {
            return Err("no command".to_string());
        };
        let mut parsed_arguments = Self {
            command: command.clone(),
            ..Self::default()
        };
        // Step 1: the options, each of which may take a value.
        let mut remaining_arguments = arguments[1..].iter();
        while let Some(argument) = remaining_arguments.next() {
            match argument.as_str() {
                "--project" => {
                    let project_directory_text = remaining_arguments
                        .next()
                        .ok_or_else(|| "`--project` needs a folder".to_string())?;
                    parsed_arguments.project_directory =
                        Some(PathBuf::from(project_directory_text));
                }
                "--build-target" => {
                    let build_target_text = remaining_arguments
                        .next()
                        .ok_or_else(|| "`--build-target` needs a target".to_string())?;
                    parsed_arguments.build_target = Some(build_target_text.clone());
                }
                "--local" => parsed_arguments.read_local = true,
                "--json" => parsed_arguments.as_json = true,
                other => return Err(format!("`{other}` is not an option this tool takes")),
            }
        }
        // Step 2: the command decides which options it needs.
        match parsed_arguments.command.as_str() {
            "list" => {
                if parsed_arguments.project_directory.is_some()
                    || parsed_arguments.build_target.is_some()
                    || parsed_arguments.read_local
                {
                    return Err("`list` takes no project and no build target".to_string());
                }
            }
            "resolve" | "baked" | "software_renderer_config" => {
                if parsed_arguments.project_directory.is_none() {
                    return Err(format!(
                        "`{}` needs `--project <dir>`",
                        parsed_arguments.command
                    ));
                }
            }
            other => return Err(format!("`{other}` is not a command")),
        }
        Ok(parsed_arguments)
    }
}

// =============================================================================
// Entry point
// =============================================================================

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        }
    }
}

/// Runs the command line: `--help` prints the help text, and every other
/// command line is parsed and run.
///
/// # Errors
///
/// Returns the refusal from `Arguments::parse`, with the help text appended,
/// the message from finding the repository root or reading the settings index,
/// or whatever the chosen command reports.
fn run(arguments: &[String]) -> Result<(), String> {
    // Step 1: the help request, which needs no command.
    if arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    // Step 2: the command line, read into a command and its options.
    let parsed_arguments =
        Arguments::parse(arguments).map_err(|message| format!("{message}\n{USAGE}"))?;
    // Step 3: the index every command reads, then the command itself.
    let repository_root = pill_settings::repository_root()?;
    let settings_index =
        SettingsIndex::read(&repository_root).map_err(|error| error.to_string())?;
    match parsed_arguments.command.as_str() {
        "list" => {
            print!("{}", list::render(&settings_index));
            Ok(())
        }
        "resolve" => print_resolution(&repository_root, &settings_index, &parsed_arguments),
        "baked" => print_baked_settings(&repository_root, &settings_index, &parsed_arguments),
        "software_renderer_config" => {
            print_software_renderer_config(&repository_root, &settings_index, &parsed_arguments)
        }
        other => Err(format!("`{other}` is not a command")),
    }
}

/// Builds the request the command line describes and resolves it.
///
/// # Errors
///
/// Returns a message when the project folder holds no settings file, when the
/// `--build-target` text does not parse, or when the resolution fails.
fn resolve_from_arguments(
    repository_root: &Path,
    settings_index: &SettingsIndex,
    arguments: &Arguments,
) -> Result<Resolution, String> {
    let project_directory = require_project(
        arguments
            .project_directory
            .as_deref()
            .ok_or_else(|| format!("`{}` needs `--project <dir>`", arguments.command))?,
    )
    .map_err(|error| error.to_string())?;
    let build_target = match &arguments.build_target {
        Some(target) => Some(BuildTargetId::parse(target)?),
        None => None,
    };
    resolve_project(
        repository_root,
        settings_index,
        &ResolveRequest {
            project_directory,
            build_target,
            read_local: arguments.read_local,
        },
    )
}

/// Prints one build's software renderer config as JSON, and its warnings on stderr.
///
/// # Errors
///
/// Returns a message when the resolution fails; when the build names no embedded device config,
/// because a build without one has no software renderer config; or when its
/// `max_resolution` is not a `[width, height]` pair.
fn print_software_renderer_config(
    repository_root: &Path,
    settings_index: &SettingsIndex,
    arguments: &Arguments,
) -> Result<(), String> {
    let resolution = resolve_from_arguments(repository_root, settings_index, arguments)?;
    println!("{}", software_renderer_config_json(&resolution)?);
    for diagnostic in resolution.settings.diagnostics() {
        eprintln!("warning: {diagnostic}");
    }
    Ok(())
}

/// Prints the resolution a shipping bundle carries, as JSON.
///
/// A shipped build has no settings file, so this is the only way a project's
/// values reach it. Any diagnostic stops the run before the JSON is printed, so
/// a shipped artifact never carries a value that nothing used. A key a shipped
/// build ignored would be a bug that only shows up on the device.
///
/// # Errors
///
/// Returns a message when the resolution fails, when it reported any
/// diagnostic, or when the settings cannot be written as JSON.
fn print_baked_settings(
    repository_root: &Path,
    settings_index: &SettingsIndex,
    arguments: &Arguments,
) -> Result<(), String> {
    // Step 1: resolve, so the diagnostics are known before anything is printed.
    let resolution = resolve_from_arguments(repository_root, settings_index, arguments)?;
    // Step 2: refuse the build when the resolution reported anything.
    let diagnostics = resolution.settings.diagnostics();
    if !diagnostics.is_empty() {
        for diagnostic in diagnostics {
            eprintln!("error: {diagnostic}");
        }
        return Err(format!(
            "the resolution reported {} setting(s) a shipped build cannot carry",
            diagnostics.len()
        ));
    }
    // Step 3: the settings the bundle carries, as JSON.
    let baked_settings =
        BakedSettings::from_resolved(&resolution.settings, arguments.build_target.as_deref());
    let json_text = baked_settings.to_json()?;
    println!("{json_text}");
    Ok(())
}

/// Prints one project's values and the source of each, as text or as JSON.
///
/// # Errors
///
/// Returns a message when the resolution fails, and prints nothing in that
/// case.
fn print_resolution(
    repository_root: &Path,
    settings_index: &SettingsIndex,
    arguments: &Arguments,
) -> Result<(), String> {
    // Step 1: resolve the project before printing anything.
    let resolution = resolve_from_arguments(repository_root, settings_index, arguments)?;
    // Step 2: the report, as JSON when the command asked for it.
    if arguments.as_json {
        println!("{}", to_json_text(&resolution));
        return Ok(());
    }
    if let Some(embedded_device) = &resolution.embedded_device {
        println!("embedded_device {embedded_device}");
    }
    if let Some(triple) = &resolution.triple {
        println!("triple {triple}");
    }
    if let Some(chip) = &resolution.chip {
        println!("chip {chip}");
    }
    if let Some(renderer) = &resolution.renderer {
        println!("renderer {renderer}");
    }
    for (path, value) in resolution.settings.all_values() {
        println!(
            "{path} = {}  # {}",
            list::yaml(&value.value),
            pill_settings::resolve::source_text(&value.source)
        );
    }
    // Step 3: the warnings, on stderr, so the report on stdout stays clean.
    for diagnostic in resolution.settings.diagnostics() {
        eprintln!("warning: {diagnostic}");
    }
    Ok(())
}

/// Builds the JSON report a script reads.
///
/// The report holds the build's embedded_device, triple, chip and renderer, the share of
/// the app partition its image may fill, every setting with the source it came
/// from, and the diagnostics.
fn to_json_text(resolution: &pill_settings::resolve::Resolution) -> String {
    let mut settings_by_path = serde_json::Map::new();
    for (path, resolved) in resolution.settings.all_values() {
        settings_by_path.insert(
            path,
            serde_json::json!({
                "value": to_json_value(&resolved.value),
                "source": resolved.source.describe(),
            }),
        );
    }
    let diagnostics: Vec<String> = resolution
        .settings
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.to_string())
        .collect();
    let document = serde_json::json!({
        "embedded_device": resolution.embedded_device,
        "triple": resolution.triple,
        "chip": resolution.chip,
        "renderer": resolution.renderer,
        "flash_use_limit_percent": resolution.flash_use_limit_percent,
        "settings": settings_by_path,
        "diagnostics": diagnostics,
    });
    serde_json::to_string_pretty(&document).unwrap_or_else(|_| "{}".to_string())
}

/// Converts one settings value into JSON.
fn to_json_value(settings_value: &SettingsValue) -> serde_json::Value {
    match settings_value {
        SettingsValue::Bool(boolean) => serde_json::Value::Bool(*boolean),
        SettingsValue::Integer(integer) => serde_json::Value::from(*integer),
        SettingsValue::Float(float) => serde_json::Value::from(*float),
        SettingsValue::Text(text) => serde_json::Value::String(text.clone()),
        SettingsValue::List(items) => {
            serde_json::Value::Array(items.iter().map(to_json_value).collect())
        }
        SettingsValue::Table(table) => {
            let mut table_json = serde_json::Map::new();
            for (key, value) in table {
                table_json.insert(key.clone(), to_json_value(value));
            }
            serde_json::Value::Object(table_json)
        }
    }
}
