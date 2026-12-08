//! The translator's two commands: one says what a project asks of a build
//! target, the other writes the Rust that one shader generates.
//!
//! # Responsibilities
//!
//! - Read a project's assets and shaders into requirements
//!   (`pill_shader_translator::check::scan`).
//! - Compare them with the target's config, print the report and exit
//!   non-zero when the target refuses ([`run`]).
//! - Write the resolved plan where a bundle can carry it. The bundle generates
//!   code for the project shaders the plan keeps.
//! - Emit one shader's generated module ([`emit`]), which a bundle links beside
//!   the built-in ones.
//!
//! # Design
//!
//! The shipping build runs the check before it compiles and stops on a non-zero
//! exit, then runs `emit` for each shader the plan keeps. Both steps call this
//! one binary, so the report and the shader code a build carries come from one
//! answer. The device does not read the plan: it works out each material's
//! shading method from the render config, which can differ from what the report says.
//!
//! The exit codes are the contract. 0 means everything runs as written or is
//! degraded. 1 means the target refuses something. 2 means the command itself
//! could not run, because the target was missing or a file would not read. A
//! build must treat 2 as a failure too, because a check that could not run is
//! not a pass.

// Standard library
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Exit code for a project the target refuses.
const REFUSED_EXIT_CODE: u8 = 1;

/// Exit code for a command that could not do its work.
const FAILED_EXIT_CODE: u8 = 2;

/// The usage text, printed for `--help` and for a command it cannot read.
const USAGE: &str = "\
pill_shader_check check --project <dir> --target <frontend>[.<name>] [--plan <path>]
pill_shader_check emit --name <shader> --vertex <file> --fragment <file> [--out <file>]

Splits a project's assets into the requirements one target must meet, prints
the report and exits non-zero when the target refuses something, or writes one
shader's generated Rust module, which a bundle links beside the built-ins.

  --project <dir>       the project folder holding project_settings.yaml and res
  --target <build>      the build the check is for, spelled `embedded_device.esp32_c6` (or a
                        frontend on its own for its shared settings)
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
            ExitCode::from(FAILED_EXIT_CODE)
        }
    }
}

/// Runs the command, returning the exit code to report.
///
/// # Errors
///
/// Returns a message when the command cannot do its work. That happens when the
/// arguments name no command, when the project has no such target, or when a
/// file does not read.
fn run(arguments: &[String]) -> Result<u8, String> {
    if arguments.is_empty() || arguments.iter().any(|argument| argument == "--help") {
        print!("{USAGE}");
        return Ok(if arguments.is_empty() {
            FAILED_EXIT_CODE
        } else {
            0
        });
    }
    let Some(command) = arguments.first() else {
        print!("{USAGE}");
        return Ok(FAILED_EXIT_CODE);
    };
    match command.as_str() {
        "check" => {}
        "emit" => return emit(arguments),
        other => return Err(format!("`{other}` is not a command\n\n{USAGE}")),
    }
    let project_root = flag_value(arguments, "--project").ok_or("`check` needs --project <dir>")?;
    let target_name =
        flag_value(arguments, "--target").ok_or("`check` needs --target <frontend>[.<name>]")?;
    let plan_path = flag_value(arguments, "--plan").map(PathBuf::from);
    check(Path::new(&project_root), &target_name, plan_path.as_deref())
}

/// Returns the value of `--flag value` or `--flag=value` in `arguments`.
fn flag_value(arguments: &[String], flag_name: &str) -> Option<String> {
    let mut remaining_arguments = arguments.iter();
    while let Some(argument) = remaining_arguments.next() {
        if let Some(value) = argument.strip_prefix(&format!("{flag_name}=")) {
            return Some(value.to_string());
        }
        if argument == flag_name {
            return remaining_arguments.next().cloned();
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
    let shader_name = flag_value(arguments, "--name").ok_or("`emit` needs --name <shader>")?;
    let vertex_path = flag_value(arguments, "--vertex").ok_or("`emit` needs --vertex <file>")?;
    let fragment_path =
        flag_value(arguments, "--fragment").ok_or("`emit` needs --fragment <file>")?;
    let vertex_wgsl =
        std::fs::read_to_string(&vertex_path).map_err(|error| format!("{vertex_path}: {error}"))?;
    let fragment_wgsl = std::fs::read_to_string(&fragment_path)
        .map_err(|error| format!("{fragment_path}: {error}"))?;
    let module_source =
        pill_shader_translator::emit_shader_module(&shader_name, &vertex_wgsl, &fragment_wgsl)?;
    match flag_value(arguments, "--out") {
        Some(path) => {
            std::fs::write(&path, module_source).map_err(|error| format!("{path}: {error}"))?;
        }
        None => print!("{module_source}"),
    }
    Ok(0)
}

/// Runs the check for one project and target, printing its report.
///
/// # Errors
///
/// Returns a message when the target's settings do not resolve, when the project
/// cannot be scanned, or when the resolved plan cannot be serialized or written.
fn check(project_root: &Path, target_name: &str, plan_path: Option<&Path>) -> Result<u8, String> {
    let target = pill_shader_translator::check::target_limits(project_root, target_name)?;
    let resolution = target.config.max_resolution;
    let scan = pill_shader_translator::check::scan(project_root, resolution)?;
    for note in &scan.notes {
        println!("note: {note}");
    }
    let check_result = target.limits().check(target_name, &scan.requirements);
    print!("{}", check_result.report);
    if let Some(path) = plan_path {
        let plan_json = serde_json::to_string_pretty(&check_result.plan)
            .map_err(|error| format!("the resolved plan does not serialize: {error}"))?;
        std::fs::write(path, plan_json)
            .map_err(|error| format!("{} does not write: {error}", path.display()))?;
    }
    Ok(if check_result.report.is_refused() {
        REFUSED_EXIT_CODE
    } else {
        0
    })
}
