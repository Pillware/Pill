//! `pill_settings`: the settings index, and one project's settings resolved.
//!
//! # Responsibilities
//!
//! - `list` prints every key a project's settings file accepts, as the
//!   documented YAML list.
//! - `resolve` prints one project's resolved values with the source each came
//!   from, as text or as JSON.
//! - `baked` prints that resolution as the JSON a shipping bundle carries.
//! - Finds the checkout it reads from, so the tools can run it from any folder.
//!
//! # Design
//!
//! The tool is a thin command line over the library: `list` renders the index
//! and `resolve` hands the engine's own resolution the documents a project
//! wrote. A caller that needs a value in its own code links the library
//! instead of starting this binary, which is why the CLI keeps no logic of its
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
    profile_json, require_project, resolve_project, Resolution, ResolveRequest,
};

// =============================================================================
// Usage
// =============================================================================

/// What the command line says, when it cannot be run.
const USAGE: &str = "\
usage:
  pill_settings list
  pill_settings resolve --project <dir> [--build-target <frontend>[.<name>]] [--local] [--json]
  pill_settings baked --project <dir> [--build-target <frontend>[.<name>]] [--local]
  pill_settings profile --project <dir> --build-target <frontend>[.<name>] [--local]

`list` prints every setting a project's settings file accepts, with its default.
`resolve` prints one project's resolved values and where each came from;
`--build-target` resolves the build that target describes, and without it the
base documents are read, which is what a development run sees.
`baked` prints that resolution as the JSON a shipping bundle carries, and fails
when the resolution reported anything a shipped build must not ship with.
`profile` prints that build's render profile as JSON, in the shape the bundle's
literal and the capability check read; a build that names no board has none.";

// =============================================================================
// Arguments
// =============================================================================

/// One command line, read.
#[derive(Debug, Default, PartialEq, Eq)]
struct Arguments {
    command: String,
    project: Option<PathBuf>,
    build_target: Option<String>,
    local: bool,
    json: bool,
}

impl Arguments {
    /// Reads the command line, refusing what it cannot run.
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let Some(command) = arguments.first() else {
            return Err("no command".to_string());
        };
        let mut parsed = Self {
            command: command.clone(),
            ..Self::default()
        };
        let mut rest = arguments[1..].iter();
        while let Some(argument) = rest.next() {
            match argument.as_str() {
                "--project" => {
                    let value = rest
                        .next()
                        .ok_or_else(|| "`--project` needs a folder".to_string())?;
                    parsed.project = Some(PathBuf::from(value));
                }
                "--build-target" => {
                    let value = rest
                        .next()
                        .ok_or_else(|| "`--build-target` needs a target".to_string())?;
                    parsed.build_target = Some(value.clone());
                }
                "--local" => parsed.local = true,
                "--json" => parsed.json = true,
                other => return Err(format!("`{other}` is not an option this tool takes")),
            }
        }
        match parsed.command.as_str() {
            "list" => {
                if parsed.project.is_some() || parsed.build_target.is_some() || parsed.local {
                    return Err("`list` takes no project and no build target".to_string());
                }
            }
            "resolve" | "baked" | "profile" => {
                if parsed.project.is_none() {
                    return Err(format!("`{}` needs `--project <dir>`", parsed.command));
                }
            }
            other => return Err(format!("`{other}` is not a command")),
        }
        Ok(parsed)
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

/// Runs one command.
fn run(arguments: &[String]) -> Result<(), String> {
    if arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    let arguments = Arguments::parse(arguments).map_err(|message| format!("{message}\n{USAGE}"))?;
    let root = pill_settings::repository_root()?;
    let index = SettingsIndex::read(&root).map_err(|error| error.to_string())?;
    match arguments.command.as_str() {
        "list" => {
            print!("{}", list::render(&index));
            Ok(())
        }
        "resolve" => resolve(&root, &index, &arguments),
        "baked" => baked(&root, &index, &arguments),
        "profile" => profile(&root, &index, &arguments),
        other => Err(format!("`{other}` is not a command")),
    }
}

/// Resolves the project the command line names.
fn resolved(
    root: &Path,
    index: &SettingsIndex,
    arguments: &Arguments,
) -> Result<Resolution, String> {
    let project = require_project(
        arguments
            .project
            .as_deref()
            .ok_or_else(|| format!("`{}` needs `--project <dir>`", arguments.command))?,
    )
    .map_err(|error| error.to_string())?;
    let build_target = match &arguments.build_target {
        Some(target) => Some(BuildTargetId::parse(target)?),
        None => None,
    };
    resolve_project(
        root,
        index,
        &ResolveRequest {
            project_directory: project,
            build_target,
            read_local: arguments.local,
        },
    )
}

/// Prints the profile the build draws with, as JSON.
fn profile(root: &Path, index: &SettingsIndex, arguments: &Arguments) -> Result<(), String> {
    let resolution = resolved(root, index, arguments)?;
    println!("{}", profile_json(&resolution)?);
    for diagnostic in resolution.settings.diagnostics() {
        eprintln!("warning: {diagnostic}");
    }
    Ok(())
}

/// Prints the resolution a shipping bundle carries, as JSON.
///
/// A shipped build has no settings files, so this is the only place a project's
/// values reach it. Anything the resolution reported stops the build here rather
/// than shipping a value nobody used: a shipped artifact with a key it ignored
/// is a bug its owner would find on the device instead.
fn baked(root: &Path, index: &SettingsIndex, arguments: &Arguments) -> Result<(), String> {
    let resolution = resolved(root, index, arguments)?;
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
    let settings =
        BakedSettings::from_resolved(&resolution.settings, arguments.build_target.as_deref());
    let json = settings.to_json()?;
    println!("{json}");
    Ok(())
}

/// Resolves the project the command line names and prints the result.
fn resolve(root: &Path, index: &SettingsIndex, arguments: &Arguments) -> Result<(), String> {
    let resolution = resolved(root, index, arguments)?;
    if arguments.json {
        println!("{}", json(&resolution));
        return Ok(());
    }
    if let Some(board) = &resolution.board {
        println!("board {board}");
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
    for diagnostic in resolution.settings.diagnostics() {
        eprintln!("warning: {diagnostic}");
    }
    Ok(())
}

/// The resolution as JSON, which is what a script reads.
fn json(resolution: &pill_settings::resolve::Resolution) -> String {
    let mut values = serde_json::Map::new();
    for (path, resolved) in resolution.settings.all_values() {
        values.insert(
            path,
            serde_json::json!({
                "value": json_value(&resolved.value),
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
        "board": resolution.board,
        "triple": resolution.triple,
        "chip": resolution.chip,
        "renderer": resolution.renderer,
        "settings": values,
        "diagnostics": diagnostics,
    });
    serde_json::to_string_pretty(&document).unwrap_or_else(|_| "{}".to_string())
}

/// One resolved value as JSON.
fn json_value(value: &SettingsValue) -> serde_json::Value {
    match value {
        SettingsValue::Bool(flag) => serde_json::Value::Bool(*flag),
        SettingsValue::Integer(integer) => serde_json::Value::from(*integer),
        SettingsValue::Float(float) => serde_json::Value::from(*float),
        SettingsValue::Text(text) => serde_json::Value::String(text.clone()),
        SettingsValue::List(items) => {
            serde_json::Value::Array(items.iter().map(json_value).collect())
        }
        SettingsValue::Table(table) => {
            let mut object = serde_json::Map::new();
            for (key, value) in table {
                object.insert(key.clone(), json_value(value));
            }
            serde_json::Value::Object(object)
        }
    }
}
