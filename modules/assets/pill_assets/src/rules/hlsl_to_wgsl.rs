//! HLSL/Slang source in, WGSL out, through the `slangc` CLI.
//!
//! # Responsibilities
//!
//! - Compile every raster stage source in the root, either from its `shaders/`
//!   directory or from the root itself.
//! - Infer the stage and entry point from the file name, refusing any name that
//!   does not declare one.
//! - Find the compiler at an explicit path, from `PILL_SLANGC` or `PATH`,
//!   and refuse one inside the working directory.
//! - Kill a compiler that outlives the cook's bound, so one hung `slangc`
//!   cannot block every crate built after it.
//! - Report `slangc`'s own diagnostics when a compile fails.

// Standard library
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

// Current crate
use crate::{walk_files, CookError, Rule};

// =============================================================================
// Constants
// =============================================================================

/// The environment variable that names the compiler a cook runs, instead of
/// searching `PATH`.
const SLANGC_ENV: &str = "PILL_SLANGC";

/// The compiler's file name on this platform.
const SLANGC_EXECUTABLE: &str = if cfg!(windows) {
    "slangc.exe"
} else {
    "slangc"
};

/// How long one `slangc` run may take before the cook kills it.
///
/// A crate cooks its shader tree from its build script, so a compiler that
/// never exits would stall the whole build, not just one file.
pub(crate) const SLANGC_TIMEOUT: Duration = Duration::from_secs(120);

/// How often a running `slangc` is checked for having finished.
const SLANGC_POLL_INTERVAL: Duration = Duration::from_millis(25);

// =============================================================================
// HlslToWgsl
// =============================================================================

/// Compiles HLSL sources to WGSL beside the source through `slangc`.
///
/// The stage and entry point come from the file name. A name ending in
/// `_vertex.hlsl` is a vertex stage entered at `vs_main`, and a name ending in
/// `_fragment.hlsl` is a fragment stage entered at `fs_main`. Any other name
/// fails instead of guessing, so a typo cannot add a stage by accident. A new
/// stage is a deliberate change here.
///
/// Sources `#include` headers from an `include/` directory beside them, and
/// [`HlslToWgsl::with_include_directory`] adds directories a header is shared
/// from. [`HlslToWgsl::new`] reads a `shaders/` level below the root.
/// [`HlslToWgsl::flat_tree`] reads the root itself. The compiler comes from
/// `PILL_SLANGC` or the first `slangc` on `PATH`. A candidate inside the
/// working directory is refused.
pub struct HlslToWgsl {
    /// Glob that selects the sources, relative to the root.
    source_glob: &'static str,
    /// Directories handed to `slangc -I`, in the order they were added. The
    /// compiler searches them after the directory of the file that does the
    /// `#include`.
    include_directories: Vec<PathBuf>,
    pinned_slangc: Option<PathBuf>,
}

impl HlslToWgsl {
    /// Creates the rule for a root with a `shaders/` directory.
    ///
    /// No include path is added, so sources resolve against their own tree.
    pub fn new() -> Self {
        Self {
            source_glob: "shaders/*.hlsl",
            include_directories: Vec::new(),
            pinned_slangc: std::env::var_os(SLANGC_ENV).map(PathBuf::from),
        }
    }

    /// Creates the rule for a root that is itself the shaders directory.
    ///
    /// For a tree whose sources have no `shaders/` level to sit in, such as a
    /// tree shared by several crates that holds a few stages.
    pub fn flat_tree() -> Self {
        Self {
            source_glob: "*.hlsl",
            include_directories: Vec::new(),
            pinned_slangc: std::env::var_os(SLANGC_ENV).map(PathBuf::from),
        }
    }

    /// Also searches `directory` for the headers the sources `#include`.
    ///
    /// The method can be called more than once, and directories are searched in
    /// the order they were added.
    #[must_use]
    pub fn with_include_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.include_directories.push(directory.into());
        self
    }
}

impl Default for HlslToWgsl {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HlslToWgsl {
    fn name(&self) -> &'static str {
        "hlsl_to_wgsl"
    }

    fn input_glob(&self) -> &'static str {
        // A `shaders/` level, or the root itself for a flat tree. Headers are
        // never matched, because they live in an `include/` directory beside
        // the sources.
        self.source_glob
    }

    fn claims(&self, input: &Path) -> bool {
        // The raster stages, and nothing else. The ray tracing and compute
        // stages are SPIR-V, so `hlsl_to_spirv` claims them.
        file_name_ends_with(input, "_vertex.hlsl") || file_name_ends_with(input, "_fragment.hlsl")
    }

    fn output_for(&self, input: &Path) -> PathBuf {
        input.with_extension("wgsl")
    }

    fn extra_inputs(&self, input: &Path) -> Result<Vec<PathBuf>, CookError> {
        // Every file in an `include` directory is an input, whether or not a
        // source includes it. That covers the tree's own `include/` and any
        // directory shared with other trees. None of those files matches the
        // rule's glob, so without this a header edit would leave every output
        // looking fresh.
        let mut headers = Vec::new();
        if let Some(parent) = input.parent() {
            headers.extend(walk_files(&parent.join("include"))?);
        }
        for directory in &self.include_directories {
            headers.extend(walk_files(directory)?);
        }
        Ok(headers)
    }

    fn build(&self, input: &Path, output: &Path) -> Result<(), CookError> {
        // Step 1: Read the entry point and stage from the file name, and find
        // the compiler.
        let (entry_point, stage) = entry_and_stage_for(input)?;
        let compiler_path =
            slangc_path(self.pinned_slangc.as_deref()).map_err(|detail| CookError::Rule {
                rule: self.name(),
                input: input.to_owned(),
                detail,
            })?;

        // Step 2: Build the command line and run the compiler with the cook's
        // time limit. Without `-entry`, every marked function is compiled.
        let source = std::fs::read_to_string(input).map_err(|error| CookError::Rule {
            rule: self.name(),
            input: input.to_owned(),
            detail: format!("cannot read the source: {error}"),
        })?;
        let mut slangc_command = Command::new(&compiler_path);
        slangc_command.arg(input).args(["-target", "wgsl"]);
        if source.matches("[shader(").count() < 2 {
            slangc_command.args(["-entry", entry_point, "-stage", stage]);
        }
        for directory in &self.include_directories {
            slangc_command.arg("-I").arg(directory);
        }
        // `-O0` turns off optimization and `-g` keeps debug info, so the
        // emitted WGSL still shows the variable names from the HLSL.
        slangc_command.args(["-O0", "-g", "-o"]).arg(output);
        let cook_output = run_bounded_command(slangc_command, &compiler_path, SLANGC_TIMEOUT)
            .map_err(|detail| CookError::Rule {
                rule: self.name(),
                input: input.to_owned(),
                detail,
            })?;

        // Step 3: Report a failed compile with the compiler's own output.
        if !cook_output.status.success() {
            return Err(CookError::Rule {
                rule: self.name(),
                input: input.to_owned(),
                detail: format!(
                    "slangc exited with {:?}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                    cook_output.status.code(),
                    String::from_utf8_lossy(&cook_output.stdout).trim_end(),
                    String::from_utf8_lossy(&cook_output.stderr).trim_end(),
                ),
            });
        }

        // Step 4: Keep the vertex position bit-identical between the prepass
        // and the forward pass on every driver. slangc writes the builtin
        // without `@invariant`, so the cook marks it in the cooked WGSL.
        if stage == "vertex" {
            let wgsl = std::fs::read_to_string(output).map_err(|error| CookError::Rule {
                rule: self.name(),
                input: input.to_owned(),
                detail: format!("cannot read cooked vertex output: {error}"),
            })?;
            let marked = mark_vertex_position_invariant(&wgsl);
            if marked != wgsl {
                std::fs::write(output, marked).map_err(|error| CookError::Rule {
                    rule: self.name(),
                    input: input.to_owned(),
                    detail: format!("cannot write invariant vertex output: {error}"),
                })?;
            }
        }
        Ok(())
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Runs `command` to completion, killing it once `timeout` has passed.
///
/// Both output streams are captured, as [`Command::output`] would capture them,
/// so a failed compile still reports the compiler's own diagnostics. A run that
/// outlives the bound is killed and reported. The kill is always followed by a
/// wait, so no child process outlives the cook.
///
/// # Errors
///
/// Returns a message naming `compiler_path` when the process cannot be started
/// or waited for, or when it is still running after `timeout` and is killed.
pub(crate) fn run_bounded_command(
    mut command: Command,
    compiler_path: &Path,
    timeout: Duration,
) -> Result<Output, String> {
    // Step 1: Start the compiler with both output streams captured.
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{}: {error}", compiler_path.display()))?;

    // Step 2: Wait for it, killing it once the bound has passed.
    let started_at = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error) => return Err(format!("{}: {error}", compiler_path.display())),
        }
        if started_at.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{} did not finish within {timeout:?} and was killed",
                compiler_path.display()
            ));
        }
        std::thread::sleep(SLANGC_POLL_INTERVAL);
    }

    // Step 3: Collect the captured output.
    child
        .wait_with_output()
        .map_err(|error| format!("{}: {error}", compiler_path.display()))
}

/// Returns the `slangc` a cook may run.
///
/// A bare name is never passed to the operating system for it to look up. On
/// Windows, `CreateProcess` searches the working directory before it searches
/// `PATH`, and on any platform a `PATH` entry can point at that directory. A
/// project could therefore have its own `slangc.exe` run by a cook that was
/// only asked to compile a shader.
///
/// `PILL_SLANGC` names the compiler outright. Without it, the search goes
/// through `PATH` in order and refuses any candidate inside the working
/// directory.
///
/// # Errors
///
/// Returns a message when the working directory cannot be read, when
/// `PILL_SLANGC` names a path the check refuses, or when no `slangc` is found.
/// The last message says how to set `PILL_SLANGC` or where to install Slang.
pub(crate) fn slangc_path(pinned_compiler: Option<&Path>) -> Result<PathBuf, String> {
    let working_directory = std::env::current_dir()
        .map_err(|error| format!("cannot read the working directory: {error}"))?;
    resolve_slangc(
        pinned_compiler.map(|path| path.as_os_str().to_owned()),
        std::env::var_os("PATH"),
        &working_directory,
    )
}

/// Does the same lookup as [`slangc_path`], but over values the caller supplies.
///
/// A test can pass the `PATH` value and the working directory to check
/// against, instead of using the process's own.
///
/// # Errors
///
/// Returns a message when the working directory cannot be turned into a full
/// path, when the pinned compiler fails the candidate check, or when no
/// acceptable compiler is found on `PATH`.
fn resolve_slangc(
    pinned_compiler: Option<OsString>,
    path_variable: Option<OsString>,
    working_directory: &Path,
) -> Result<PathBuf, String> {
    let working_directory = working_directory.canonicalize().map_err(|error| {
        format!(
            "cannot resolve the working directory {}: {error}",
            working_directory.display()
        )
    })?;

    // Step 1: A pinned compiler is used as given, once it passes the check.
    if let Some(pinned_compiler) = pinned_compiler {
        let pinned_compiler = PathBuf::from(pinned_compiler);
        check_compiler_candidate(&pinned_compiler, &working_directory).map_err(|reason| {
            format!(
                "{SLANGC_ENV} names {} but {reason}",
                pinned_compiler.display()
            )
        })?;
        return Ok(pinned_compiler);
    }

    // Step 2: Otherwise take the first acceptable compiler on `PATH`, in order.
    for directory in path_variable
        .iter()
        .flat_map(|paths| std::env::split_paths(paths))
    {
        // An empty entry means the working directory, and a relative one is
        // read from there too. That is the one place a cook must not take a
        // compiler from.
        if directory.as_os_str().is_empty() || !directory.is_absolute() {
            continue;
        }
        let candidate = directory.join(SLANGC_EXECUTABLE);
        if !candidate.is_file() {
            continue;
        }
        check_compiler_candidate(&candidate, &working_directory)
            .map_err(|reason| format!("{} is on PATH but {reason}", candidate.display()))?;
        return Ok(candidate);
    }
    Err(format!(
        "no {SLANGC_EXECUTABLE} found: set {SLANGC_ENV} to its path, or install Slang \
         from https://github.com/shader-slang/slang/releases"
    ))
}

/// Returns `Ok` when a cook may run `candidate`, and `Err` with the reason it
/// may not.
///
/// # Errors
///
/// Returns the reason `candidate` is unusable. It is not an absolute path, it
/// is not a file, its real path cannot be read, or it resolves inside
/// `working_directory`.
fn check_compiler_candidate(candidate: &Path, working_directory: &Path) -> Result<(), String> {
    if !candidate.is_absolute() {
        return Err(
            "it is not an absolute path, so it would resolve against the working directory"
                .to_owned(),
        );
    }
    if !candidate.is_file() {
        return Err("it is not a file".to_owned());
    }
    let resolved_path = candidate
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if resolved_path.starts_with(working_directory) {
        return Err(
            "it is inside the working directory, where a project could have put it".to_owned(),
        );
    }
    Ok(())
}

/// Returns the entry point and stage that `file` declares through its name.
///
/// # Errors
///
/// Returns [`CookError::Rule`] when the name ends in neither `_vertex.hlsl` nor
/// `_fragment.hlsl`. A guessed stage would produce a shader that fails at
/// pipeline creation instead of here.
fn entry_and_stage_for(file: &Path) -> Result<(&'static str, &'static str), CookError> {
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if file_name_ends_with(file, "_vertex.hlsl") {
        return Ok(("vs_main", "vertex"));
    }
    if file_name_ends_with(file, "_fragment.hlsl") {
        return Ok(("fs_main", "fragment"));
    }
    Err(CookError::Rule {
        rule: "hlsl_to_wgsl",
        input: file.to_owned(),
        detail: format!(
            "cannot infer a stage from {name}: name a raster source *_vertex.hlsl or \
             *_fragment.hlsl, or a ray tracing or compute source *_raygen.hlsl, *_miss.hlsl, \
             *_closesthit.hlsl, *_anyhit.hlsl, *_intersection.hlsl or *_compute.hlsl"
        ),
    })
}

/// Returns true when `file`'s name ends with `suffix`.
fn file_name_ends_with(file: &Path, suffix: &str) -> bool {
    file.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(suffix))
}

/// Marks a vertex stage's `@builtin(position)` output `@invariant`.
///
/// A line that already carries `@invariant` is left alone, so cooking the
/// same source twice cannot double the attribute.
fn mark_vertex_position_invariant(wgsl: &str) -> String {
    wgsl.lines()
        .map(|line| {
            if line.contains("@builtin(position)") && !line.contains("@invariant") {
                line.replace("@builtin(position)", "@builtin(position) @invariant")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<String>>()
        .join("\n")
        + if wgsl.ends_with('\n') { "\n" } else { "" }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_output_sits_beside_the_source() {
        let rule = HlslToWgsl::new();

        assert_eq!(
            rule.output_for(Path::new("shaders/default_vertex.hlsl")),
            PathBuf::from("shaders/default_vertex.wgsl")
        );
        assert_eq!(rule.input_glob(), "shaders/*.hlsl");
    }

    #[test]
    fn a_flat_tree_takes_its_sources_from_the_root() {
        assert_eq!(HlslToWgsl::new().input_glob(), "shaders/*.hlsl");
        assert_eq!(HlslToWgsl::flat_tree().input_glob(), "*.hlsl");
    }

    #[test]
    fn an_include_path_is_searched_after_the_trees_own() {
        let shared_include_directory = Path::new("../common_shaders");
        let configured_rule = HlslToWgsl::new().with_include_directory(shared_include_directory);

        assert_eq!(
            configured_rule.include_directories,
            vec![PathBuf::from(shared_include_directory)]
        );
        assert!(HlslToWgsl::new().include_directories.is_empty());
    }

    #[test]
    fn the_stage_comes_from_the_name_suffix() {
        assert_eq!(
            entry_and_stage_for(Path::new("shaders/unlit_fragment.hlsl")).expect("fragment"),
            ("fs_main", "fragment")
        );
        assert_eq!(
            entry_and_stage_for(Path::new("shaders/default_vertex.hlsl")).expect("vertex"),
            ("vs_main", "vertex")
        );
    }

    #[test]
    fn a_name_without_a_stage_is_refused() {
        let refused = entry_and_stage_for(Path::new("shaders/helpers.hlsl"));

        assert!(matches!(refused, Err(CookError::Rule { .. })));
    }

    #[test]
    fn the_cook_marks_the_vertex_position_invariant() {
        let cooked = "struct Output {\n    @builtin(position) position_0 : vec4<f32>,\n};\n";

        let marked = mark_vertex_position_invariant(cooked);

        assert!(marked.contains("@builtin(position) @invariant position_0"));
        assert_eq!(mark_vertex_position_invariant(&marked), marked);
    }

    /// A compiler pinned to a path that does not exist fails the cook with the
    /// variable's name in the message. The developer who pinned it is told what
    /// the cook looked at, instead of getting the diagnostics of whichever
    /// `slangc` PATH happened to hold.
    #[test]
    fn a_pinned_compiler_that_is_not_there_is_reported() {
        let mut hlsl_to_wgsl = HlslToWgsl::new();
        hlsl_to_wgsl.pinned_slangc = Some(std::env::temp_dir().join("pill_assets_no_such_slangc"));

        let built = hlsl_to_wgsl.build(
            Path::new("shaders/default_vertex.hlsl"),
            Path::new("shaders/default_vertex.wgsl"),
        );

        let Err(CookError::Rule { detail, .. }) = built else {
            panic!("a missing pinned compiler must fail the cook: {built:?}");
        };
        assert!(detail.contains(SLANGC_ENV), "{detail}");
    }

    /// A scratch directory for the resolver, emptied first.
    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir()
            .join("pill_assets_slangc")
            .join(format!("{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        directory
    }

    /// A directory holding a `slangc` a cook could run.
    fn with_compiler(name: &str) -> PathBuf {
        let directory = scratch(name);
        std::fs::write(directory.join(SLANGC_EXECUTABLE), b"a compiler").expect("compiler");
        directory
    }

    fn path_variable_for(directory: &Path) -> OsString {
        std::env::join_paths([directory]).expect("one entry")
    }

    /// This is the hazard the resolution exists for. A project carries its own
    /// `slangc.exe` beside its crate, so a compiler found on `PATH` resolves
    /// inside the working directory.
    #[test]
    fn a_compiler_inside_the_working_directory_is_refused() {
        let project = with_compiler("planted");

        let refused = resolve_slangc(None, Some(path_variable_for(&project)), &project);

        let detail = refused.expect_err("a project-local compiler must be refused");
        assert!(detail.contains("working directory"), "{detail}");
    }

    #[test]
    fn the_first_path_entry_holding_a_compiler_wins() {
        let tools = with_compiler("tools");
        let elsewhere = scratch("elsewhere");
        let empty = scratch("empty");
        let path_variable =
            std::env::join_paths([&empty, &tools, &elsewhere]).expect("three entries");

        assert_eq!(
            resolve_slangc(None, Some(path_variable), &elsewhere),
            Ok(tools.join(SLANGC_EXECUTABLE))
        );
    }

    #[test]
    fn a_pinned_compiler_outside_the_working_directory_is_taken() {
        let tools = with_compiler("pinned");
        let project = scratch("project");

        assert_eq!(
            resolve_slangc(
                Some(tools.join(SLANGC_EXECUTABLE).into_os_string()),
                None,
                &project
            ),
            Ok(tools.join(SLANGC_EXECUTABLE))
        );
    }

    /// A pin is a path, never a name. A bare name would be resolved against the
    /// working directory again, which is exactly what the check exists to
    /// prevent.
    #[test]
    fn a_pinned_name_is_refused() {
        let project = with_compiler("named");

        let refused = resolve_slangc(Some(OsString::from(SLANGC_EXECUTABLE)), None, &project);

        let detail = refused.expect_err("a bare name is not a path");
        assert!(detail.contains("absolute"), "{detail}");
    }

    #[test]
    fn nothing_found_names_the_variable_to_set() {
        let project = scratch("nothing");

        let refused = resolve_slangc(None, Some(OsString::new()), &project);

        let detail = refused.expect_err("an empty PATH has no compiler");
        assert!(detail.contains(SLANGC_ENV), "{detail}");
    }

    /// A compiler that never exits is killed once the bound passes. One stuck
    /// process must not hold up every crate built after it.
    #[test]
    fn a_compiler_that_never_finishes_is_killed() {
        let detail = run_bounded_command(
            slow_command(),
            Path::new(SLANGC_EXECUTABLE),
            Duration::from_millis(100),
        )
        .expect_err("the command outlives the bound");

        assert!(detail.contains("did not finish within"), "{detail}");
        assert!(detail.contains(SLANGC_EXECUTABLE), "{detail}");
    }

    /// A command that stays alive far longer than any test's bound, and writes
    /// too little to fill a pipe.
    fn slow_command() -> Command {
        if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "ping", "-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        }
    }
}
