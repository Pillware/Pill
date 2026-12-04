//! The translator's commands: what one project asks of one target, and the Rust
//! one of its shaders generates.
//!
//! # Responsibilities
//!
//! - Read a project's assets and shaders into requirements
//!   (`pill_shader_translator::check::scan`).
//! - Compare them with the target's profile, print the report and exit
//!   non-zero when the target refuses ([`run`]).
//! - Write the resolved plan where a bundle can carry it, so the device draws
//!   what this command decided.
//! - Emit one shader's generated module ([`emit`]), which a bundle links beside
//!   the built-in ones.
//!
//! # Design
//!
//! One binary, three callers: the shipping build runs the check before it
//! compiles and stops on a non-zero exit, the editor runs the same check on
//! save, and the bundle build runs `emit` for each shader the plan keeps. There
//! is no second implementation of the answer, which is what keeps the build,
//! the editor and the device from disagreeing.
//!
//! The exit codes are the contract: 0 when everything runs as written or is
//! degraded, 1 when the target refuses something, 2 when the command itself
//! cannot run (a missing target, an unreadable file) - which a build must also
//! treat as a failure, because a check that could not run is not a pass.

// Standard library
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Exit code for a project the target refuses.
const REFUSED: u8 = 1;

/// Exit code for a command that could not do its work.
const FAILED: u8 = 2;

/// The usage text, printed for `--help` and for a command it cannot read.
const USAGE: &str = "\
pill_shader_check check --project <dir> --target <name> --board-config <dir> [--plan <path>]
pill_shader_check emit --name <shader> --vertex <file> --fragment <file> [--out <file>]

Splits a project's assets into the requirements one target must meet, prints
the report and exits non-zero when the target refuses something, or writes one
shader's generated Rust module, which a bundle links beside the built-ins.

  --project <dir>       the project folder holding project_settings.yaml and res
  --target <name>       one of the targets that file declares
  --board-config <dir>  the board folder holding that target's render_profile.yaml
  --plan <path>         write the resolved plan there as JSON
  --name <shader>       the name the emitted module's `ShaderInfo` carries
  --vertex <file>       the vertex stage the shader pairs with, as WGSL
  --fragment <file>     the fragment stage, as WGSL
  --out <file>          write the module there instead of stdout
";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(FAILED)
        }
    }
}

/// Runs the command, returning the exit code to report.
///
/// # Errors
///
/// Returns a message when the command cannot do its work: the arguments do not
/// name a command, the project has no such target, or a file does not read.
fn run(arguments: &[String]) -> Result<u8, String> {
    if arguments.is_empty() || arguments.iter().any(|argument| argument == "--help") {
        print!("{USAGE}");
        return Ok(if arguments.is_empty() { FAILED } else { 0 });
    }
    let Some(command) = arguments.first() else {
        print!("{USAGE}");
        return Ok(FAILED);
    };
    match command.as_str() {
        "check" => {}
        "emit" => return emit(arguments),
        other => return Err(format!("`{other}` is not a command\n\n{USAGE}")),
    }
    let project = value_of(arguments, "--project").ok_or("`check` needs --project <dir>")?;
    let target_name = value_of(arguments, "--target").ok_or("`check` needs --target <name>")?;
    let board_config =
        value_of(arguments, "--board-config").ok_or("`check` needs --board-config <dir>")?;
    let plan = value_of(arguments, "--plan").map(PathBuf::from);
    check(
        Path::new(&project),
        &target_name,
        Path::new(&board_config),
        plan.as_deref(),
    )
}

/// The value of `--flag value` or `--flag=value` in `arguments`.
fn value_of(arguments: &[String], flag: &str) -> Option<String> {
    let mut values = arguments.iter();
    while let Some(argument) = values.next() {
        if let Some(value) = argument.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_string());
        }
        if argument == flag {
            return values.next().cloned();
        }
    }
    None
}

/// Runs the emit command for one shader, writing its generated module.
///
/// # Errors
///
/// Returns a message when a stage does not read, when the walk does not cover
/// the shader, or when the module does not write.
fn emit(arguments: &[String]) -> Result<u8, String> {
    let name = value_of(arguments, "--name").ok_or("`emit` needs --name <shader>")?;
    let vertex_path = value_of(arguments, "--vertex").ok_or("`emit` needs --vertex <file>")?;
    let fragment_path =
        value_of(arguments, "--fragment").ok_or("`emit` needs --fragment <file>")?;
    let vertex =
        std::fs::read_to_string(&vertex_path).map_err(|error| format!("{vertex_path}: {error}"))?;
    let fragment = std::fs::read_to_string(&fragment_path)
        .map_err(|error| format!("{fragment_path}: {error}"))?;
    let module = pill_shader_translator::emit_shader_module(&name, &vertex, &fragment)?;
    match value_of(arguments, "--out") {
        Some(path) => {
            std::fs::write(&path, module).map_err(|error| format!("{path}: {error}"))?;
        }
        None => print!("{module}"),
    }
    Ok(0)
}

/// Runs the check for one project and target, printing its report.
fn check(
    project: &Path,
    target_name: &str,
    board_config: &Path,
    plan_path: Option<&Path>,
) -> Result<u8, String> {
    let target = pill_shader_translator::check::target_limits(project, target_name, board_config)?;
    let resolution = target.profile.max_resolution;
    let scan = pill_shader_translator::check::scan(project, resolution)?;
    for note in &scan.notes {
        println!("note: {note}");
    }
    let result = target.limits().check(target_name, &scan.requirements);
    print!("{}", result.report);
    if let Some(path) = plan_path {
        let json = serde_json::to_string_pretty(&result.plan)
            .map_err(|error| format!("the resolved plan does not serialize: {error}"))?;
        std::fs::write(path, json)
            .map_err(|error| format!("{} does not write: {error}", path.display()))?;
    }
    Ok(if result.report.is_refused() {
        REFUSED
    } else {
        0
    })
}
