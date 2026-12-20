//! The background half of the fast patch. It compiles one body and loads the
//! library that comes out of it.
//!
//! # Responsibilities
//!
//! - Hold everything one patch build needs, so it can move to another thread
//!   and come back without borrowing the frame, the engine or the session.
//! - Run the replayed `rustc` invocation and load the library it writes. The
//!   written file is read once here, before the load, so the platform's scan
//!   of a new file is paid on this thread instead of at the frame boundary.
//!
//! # Design
//!
//! Building one body (a `rustc` run plus a `LoadLibrary`) takes hundreds of
//! milliseconds, so it runs off the frame thread. The frame thread prepares a
//! [`PatchAttempt`], a worker turns it into [`BodyOutcome`]s, and the frame
//! boundary installs them.
//!
//! Nothing in this file touches the engine, a loaded module artifact or the
//! session. That is what makes the build safe on any thread. No dispatch slot
//! is written, no registry changes, and nothing owned by the thread that owns
//! the frame boundary is used.

// Standard library
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// External crates
use libloading::Library;
use pill_core::debug;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;

// Current crate
use super::compile::CargoRustcLine;
use super::{failure_code, source, PatchRefusal, PatchStages};

// =============================================================================
// Types
// =============================================================================

/// One pending patch attempt.
///
/// It holds what the frame thread prepared for the build, and what the worker
/// or the activation still needs.
///
/// It owns its inputs, so it can outlive the frame's borrows while the build
/// runs. Nothing in it points into the engine, an artifact or the session.
pub(crate) struct PatchAttempt {
    /// The changed file, for the snapshot recorded once every body is live.
    pub(super) path: PathBuf,
    /// The file's contents as read during classification.
    pub(super) new_contents: String,
    /// The modification time when those contents were read.
    pub(super) modified: Option<SystemTime>,
    /// One entry per changed body, in the order they were classified.
    pub(super) bodies: Vec<PreparedBody>,
    /// The timings recorded so far. The worker adds the compile and load
    /// times, and the activation adds its own.
    pub(super) stages: PatchStages,
    /// When the attempt began. The reported total is measured from here, so it
    /// covers preparation, the build and the wait for the next frame boundary.
    /// The frame that collects the attempt cannot time that whole interval itself,
    /// because the build happens between frames.
    pub(crate) started: Instant,
}

impl PatchAttempt {
    /// Joins the qualified names of the functions this attempt replaces, for a
    /// log line.
    pub(crate) fn join_function_names(&self) -> String {
        self.bodies
            .iter()
            .map(|body| body.qualified.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// A changed body, ready to compile.
pub(crate) struct PreparedBody {
    /// The declaration as the scanner reported it.
    pub(super) declaration: source::HotFunction,
    /// The name the engine registry and the prologue route are keyed by.
    pub(super) qualified: String,
    /// The name a dispatch slot is keyed by, which leaves out the receiver
    /// type. Preparation stores it because activation files the slot route
    /// under it.
    pub(super) slot_name: String,
    /// The patch crate's name, unique within the process.
    pub(super) crate_name: String,
    /// The generated source on disk.
    pub(super) source_path: PathBuf,
    /// Where the compiled library is written.
    pub(super) artifact_path: PathBuf,
    /// `--extern` entries beyond the ones the replayed line carries.
    pub(super) extra_externs: Vec<String>,
    /// The directory holding staged copies of the dependency rlibs the
    /// replayed line names. The replay searches it first and points the
    /// shared-slot `--extern` entries at it, so the link does not depend on
    /// files another build can overwrite.
    pub(super) staged_dependencies: PathBuf,
    /// The captured compiler invocation to replay.
    pub(super) line: CargoRustcLine,
    /// The package name, for the "can't find crate" hint.
    pub(super) package: String,
}

/// What the build produced for one body.
pub(crate) enum BodyOutcome {
    /// Compiled and loaded; the frame boundary installs it.
    Built(BuiltBody),
    /// The build failed. The running implementation is untouched, and no
    /// later body was attempted, because the build stops at the first failure.
    Failed(PatchRefusal),
}

/// A compiled and loaded patch image.
pub(crate) struct BuiltBody {
    /// The loaded library. It is never unloaded, because a dispatch slot or a
    /// function prologue points inside it for the rest of the process.
    /// Activation moves it into the host's list of loaded patches.
    pub(super) library: Library,
    /// Size on disk, for the analytics line.
    pub(super) artifact_bytes: u64,
    /// Milliseconds spent in `rustc`.
    pub(super) compile_ms: f64,
    /// Milliseconds spent loading the image.
    pub(super) load_ms: f64,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Compiles and loads the bodies of one attempt, in order.
///
/// This usually runs on the patch build thread. When that thread cannot start,
/// the caller runs it inline instead. It stops at the first failure, and the
/// bodies before that failure are still installable. The snapshot is not
/// advanced unless every body installs.
pub(crate) fn build_attempt(mut attempt: PatchAttempt) -> (PatchAttempt, Vec<BodyOutcome>) {
    let mut body_outcomes = Vec::with_capacity(attempt.bodies.len());
    for body in &attempt.bodies {
        match build_body(body) {
            Ok(built_body) => {
                let body_stages = PatchStages {
                    compile: built_body.compile_ms,
                    load: built_body.load_ms,
                    ..PatchStages::default()
                };
                attempt.stages.merge(&body_stages);
                body_outcomes.push(BodyOutcome::Built(built_body));
            }
            Err(failure) => {
                body_outcomes.push(BodyOutcome::Failed(failure));
                break;
            }
        }
    }
    (attempt, body_outcomes)
}

/// Builds the one-line detail a refused compile reports.
///
/// The compiler's message is not enough on its own. A patch that fails to link
/// a staged rlib leaves no trace of which rlib it used. `error[E0514]` and
/// `error[E0463]` both name the crate being patched, not the artifact. So the
/// staged dependency directory is appended to every refusal, which turns "the
/// patch does not compile" into a path someone can inspect.
fn compile_refusal_detail(
    first_error_line: &str,
    linker_failure_line: Option<&str>,
    package: &str,
    staged_dependencies: Option<&Path>,
) -> String {
    let cause = match linker_failure_line {
        Some(linker_failure_line) => format!("{first_error_line} - {linker_failure_line}"),
        // `can't find crate for <this crate>` names the crate being patched,
        // which reads as though its rlib is missing. The rlib is there; it no
        // longer matches the dependency rlibs the replayed line points at,
        // because one of them was rebuilt.
        None if first_error_line.contains("E0463") && first_error_line.contains(package) => {
            format!(
                "{first_error_line} - the staged rlib no longer matches the dependency \
                 rlibs it links against; a crate `{package}` depends on was \
                 rebuilt after it was staged"
            )
        }
        None => first_error_line.to_string(),
    };
    match staged_dependencies {
        Some(directory) => format!("{cause} (staged dependencies: {})", directory.display()),
        None => cause,
    }
}

/// Runs the replayed compiler over one body and loads the library it produces.
///
/// # Errors
///
/// `failure_code::COMPILE` when the compiler cannot be started or rejects the
/// generated source, and `failure_code::LOAD` when the written library cannot
/// be loaded into the process.
fn build_body(body: &PreparedBody) -> Result<BuiltBody, PatchRefusal> {
    let source_path = body.source_path.as_path();
    let artifact_path = body.artifact_path.as_path();
    let crate_name = body.crate_name.as_str();
    let staged_dependencies = Some(body.staged_dependencies.as_path());

    // Step 1: Replay the captured line over the generated source.
    let compile_started_at = Instant::now();
    let compiler_output = body
        .line
        .replay(
            source_path,
            artifact_path,
            crate_name,
            &body.extra_externs,
            staged_dependencies,
        )
        .output()
        .map_err(|error| {
            PatchRefusal::new(failure_code::COMPILE, format!("cannot run rustc: {error}"))
        })?;
    let compile_ms = compile_started_at.elapsed().as_secs_f64() * 1000.0;
    if !compiler_output.status.success() {
        let stderr = String::from_utf8_lossy(&compiler_output.stderr);
        // A link failure reports `error: linking with ... failed` first, and
        // the real cause appears only on the linker's own line further down.
        // That line is preferred when it is present.
        let linker_failure_line = stderr
            .lines()
            .map(str::trim)
            .find(|line| line.contains("rust-lld: error:") || line.contains("LNK"));
        let first_error_line = stderr
            .lines()
            .find(|line| line.starts_with("error"))
            .unwrap_or("rustc rejected the generated patch");
        let package = body.package.as_str();
        let detail = compile_refusal_detail(
            first_error_line,
            linker_failure_line,
            package,
            staged_dependencies,
        );
        // The exact command, so a failure can be reproduced instead of guessed
        // at. DEBUG because the line is long and is only wanted once something
        // has already gone wrong.
        debug!(
            target: telemetry_target::HOT_RELOAD,
            command = body
                .line
                .replay_args(
                    source_path,
                    artifact_path,
                    crate_name,
                    &body.extra_externs,
                    staged_dependencies,
                )
                .join(" ")
                .as_str(),
            "the patch compile that failed"
        );
        return Err(PatchRefusal::new(failure_code::COMPILE, detail));
    }

    // Step 2: Read the newly written file once, on this thread, before loading
    // it. The first read of a new multi-megabyte file pays for the platform's
    // anti-malware scan, and doing it here keeps that cost off the frame
    // boundary. The load below then reads a file the page cache already holds.
    // The read result is ignored on purpose. A file that cannot be read fails
    // the load with a better error than this could produce.
    let _ = std::fs::read(artifact_path);

    // Step 3: Load the image and time the load.
    let load_started_at = Instant::now();
    // SAFETY: the path names the artifact `rustc` wrote moments ago from the
    // generated source of this build. Loading it runs only the patch's own
    // initializers, against the dependency graph the replayed line named.
    let library = unsafe { Library::new(artifact_path) }.map_err(|error| {
        PatchRefusal::new(
            failure_code::LOAD,
            format!("cannot load the patch library: {error}"),
        )
    })?;
    let load_ms = load_started_at.elapsed().as_secs_f64() * 1000.0;

    // Read here, before the install, so the analytics line carries the same
    // artifact size a module reload does. This is best effort: a patch still
    // works when its size cannot be read.
    let artifact_bytes = std::fs::metadata(artifact_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);

    Ok(BuiltBody {
        library,
        artifact_bytes,
        compile_ms,
        load_ms,
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused compile has to say which staged dependency set it linked. The
    /// compiler's own message names the crate being patched, never the
    /// artifact, so without the directory a stale staging is invisible.
    #[test]
    fn a_refusal_names_the_staged_dependency_directory() {
        let staged_dependency_directory = Path::new("modules/target/hot/deps");
        let detail = compile_refusal_detail(
            "error[E0514]: found crate `pill_editor_shell` compiled by an incompatible version of rustc",
            None,
            "pill_editor_shell",
            Some(staged_dependency_directory),
        );
        assert!(detail.contains("E0514"), "{detail}");
        assert!(
            detail.contains("modules/target/hot/deps"),
            "the refusal has to name the staged dependencies: {detail}"
        );
    }

    /// The `E0463` hint explains the stale staging, and the directory is
    /// appended to it.
    #[test]
    fn a_missing_crate_refusal_explains_the_stale_staging() {
        let detail = compile_refusal_detail(
            "error[E0463]: can't find crate for `pill_editor_shell`",
            None,
            "pill_editor_shell",
            Some(Path::new("modules/target/hot/deps")),
        );
        assert!(detail.contains("rebuilt after it was staged"), "{detail}");
        assert!(detail.contains("modules/target/hot/deps"), "{detail}");
    }

    /// The linker's own line is preferred over the first error line, and the
    /// directory is appended to it too.
    #[test]
    fn a_linker_failure_keeps_its_own_line() {
        let detail = compile_refusal_detail(
            "error: linking with `rust-lld` failed",
            Some("rust-lld: error: undefined symbol: foo"),
            "pill_editor_shell",
            Some(Path::new("modules/target/hot/deps")),
        );
        assert!(detail.starts_with("error: linking with"), "{detail}");
        assert!(detail.contains("undefined symbol: foo"), "{detail}");
        assert!(detail.contains("modules/target/hot/deps"), "{detail}");
    }
}
