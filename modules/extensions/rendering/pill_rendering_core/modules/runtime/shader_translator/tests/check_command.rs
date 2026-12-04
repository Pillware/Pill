//! The check command's contract with the build: the report on stdout and a
//! non-zero exit when the target refuses.
//!
//! # Responsibilities
//!
//! - Proves the command reads a project's assets through the scan and prints
//!   one finding per requirement.
//! - Proves a target that refuses a requirement exits non-zero, which is what
//!   stops a shipping build, and one that can meet it exits zero.
//! - Proves the resolved plan is written where the bundle reads it, and that a
//!   command that cannot run fails instead of reporting a pass.
//! - Proves a target's limits come from the board folder the caller names: a
//!   board with no profile, or none named at all, is a command that failed.

// Standard library
use std::path::{Path, PathBuf};
use std::process::Command;

/// The repository's C6 DevKitC board folder, the one an embedded build reads its
/// settings and its render profile from.
///
/// The command is given the folder the way a build gives it, rather than a copy:
/// the file it reads is then the board's own, and a board that loses its profile
/// fails these tests rather than passing on a fixture.
fn c6_board_directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../../frontends/pill_embedded/res/board_configs/esp32_c6_devkitc_1_n8")
}

/// A scratch project on disk, removed when the test ends.
struct Project {
    /// The folder the command reads.
    root: PathBuf,
}

impl Project {
    /// A project with one fullscreen pass, which the C6 profile does not run.
    ///
    /// Each test names its own folder: they run in parallel, and a shared one
    /// would be deleted by whichever finished first.
    fn fullscreen_pass(name: &str) -> Project {
        let root = std::env::temp_dir().join(format!("pill_check_cli_{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("res")).expect("a scratch project");
        std::fs::write(
            root.join("project_settings.yaml"),
            "targets:\n  board:\n    board: esp32_c6_devkitc_1_n8\n    renderer: pill_software_renderer\n    on_unsupported: refuse\n  lenient:\n    board: esp32_c6_devkitc_1_n8\n    renderer: pill_software_renderer\n    accept_fallbacks: [skip_fullscreen_pass]\n",
        )
        .expect("a settings file");
        std::fs::write(
            root.join("res/bloom.render_pass"),
            "asset:\n  enabled: true\n  kind: Fullscreen\n  target: Surface\n  target_scale: 1\n  extra_targets: []\n  shader: null\n",
        )
        .expect("a pass");
        Project { root }
    }

    /// Runs the check command against this project, returning the exit code,
    /// stdout and the plan file's text.
    fn check(&self, target: &str) -> (i32, String, String) {
        self.check_on_board(target, &c6_board_directory())
    }

    /// Runs the check command with `board` as the target's board folder.
    fn check_on_board(&self, target: &str, board: &Path) -> (i32, String, String) {
        let plan = self.root.join(format!("plan-{target}.json"));
        let output = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"))
            .arg("check")
            .arg("--project")
            .arg(&self.root)
            .arg("--target")
            .arg(target)
            .arg("--board-config")
            .arg(board)
            .arg("--plan")
            .arg(&plan)
            .output()
            .expect("the command runs");
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let written = std::fs::read_to_string(&plan).unwrap_or_default();
        (output.status.code().unwrap_or(-1), stdout, written)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A target that refuses a requirement exits non-zero and writes its resolved
/// plan; the same project on a target that accepts the fallback passes with a
/// warning.
#[test]
fn a_refused_requirement_exits_non_zero_and_writes_the_plan() {
    let project = Project::fullscreen_pass("refused");
    let (code, stdout, plan) = project.check("board");

    assert!(
        stdout.contains("target board (profile esp32c6)"),
        "the report names the target and its profile: {stdout}"
    );
    assert!(
        stdout.contains("res/bloom.render_pass"),
        "the report names the asset: {stdout}"
    );
    assert!(
        stdout.contains("refused: build stopped"),
        "the report says the build stopped: {stdout}"
    );
    assert_ne!(code, 0, "a refusal is a non-zero exit: {stdout}");
    assert!(
        plan.contains("\"target\": \"board\""),
        "the resolved plan names the target: {plan}"
    );
    assert!(
        plan.contains("res/bloom.render_pass"),
        "the resolved plan names the pass: {plan}"
    );

    let (accepted, accepted_stdout, accepted_plan) = project.check("lenient");
    assert_eq!(
        accepted, 0,
        "a target that accepts the fallback degrades instead: {accepted_stdout}"
    );
    assert!(
        accepted_stdout.contains("degraded"),
        "the report says what was degraded: {accepted_stdout}"
    );
    assert!(
        !accepted_plan.is_empty(),
        "the plan is written for a target that degrades too"
    );
}

/// A command that cannot do its work says so and fails, rather than reporting a
/// pass the build would trust.
#[test]
fn an_unknown_target_fails_the_command() {
    let project = Project::fullscreen_pass("unknown_target");
    let output = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"))
        .arg("check")
        .arg("--project")
        .arg(&project.root)
        .arg("--target")
        .arg("elsewhere")
        .arg("--board-config")
        .arg(c6_board_directory())
        .output()
        .expect("the command runs");

    assert_eq!(output.status.code(), Some(2), "a broken command exits 2");
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("elsewhere"),
        "the message names the missing target: {message}"
    );
}

/// A target whose board folder carries no profile is refused with the folder it
/// looked in, instead of being drawn with another board's limits.
#[test]
fn a_board_folder_without_a_profile_fails_the_command() {
    let project = Project::fullscreen_pass("no_board_profile");
    let empty_board = project.root.join("empty_board");
    std::fs::create_dir_all(&empty_board).expect("an empty board folder");

    let (code, _, _) = project.check_on_board("board", &empty_board);

    assert_eq!(code, 2, "a check that cannot read a profile exits 2");
}

/// The command will not guess a board: without `--board-config` it fails rather
/// than reading some other board's numbers.
#[test]
fn a_check_without_a_board_folder_fails_the_command() {
    let project = Project::fullscreen_pass("no_board_config");
    let output = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"))
        .arg("check")
        .arg("--project")
        .arg(&project.root)
        .arg("--target")
        .arg("board")
        .output()
        .expect("the command runs");

    assert_eq!(output.status.code(), Some(2), "a broken command exits 2");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--board-config"),
        "the message names the argument the build must pass"
    );
}

/// The emit command writes one shader's generated module, which is what a
/// bundle links beside the built-in ones, and fails when a stage does not read.
#[test]
fn the_emit_command_writes_a_shaders_module() {
    let project = Project::fullscreen_pass("emit");
    let vertex = project.root.join("vertex.wgsl");
    let fragment = project.root.join("fragment.wgsl");
    std::fs::write(
        &vertex,
        "struct VertexInput_0
{
    @location(0) position_0 : vec3<f32>,
};

struct VertexOutput_0
{
    @builtin(position) position_0 : vec4<f32>,
};

@vertex
fn vs_main(input_0 : VertexInput_0) -> VertexOutput_0
{
    var result : VertexOutput_0;
    result.position_0 = vec4<f32>(input_0.position_0, 1.0f);
    return result;
}
",
    )
    .expect("a vertex stage");
    std::fs::write(
        &fragment,
        "struct FragmentOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

@fragment
fn fs_main() -> FragmentOutput_0
{
    var result : FragmentOutput_0;
    result.output_0 = vec4<f32>(1.0f, 0.0f, 0.0f, 1.0f);
    return result;
}
",
    )
    .expect("a fragment stage");

    let module_path = project.root.join("module.rs");
    let output = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"))
        .args(["emit", "--name", "project/flat"])
        .arg("--vertex")
        .arg(&vertex)
        .arg("--fragment")
        .arg(&fragment)
        .arg("--out")
        .arg(&module_path)
        .output()
        .expect("the command runs");
    assert_eq!(
        output.status.code(),
        Some(0),
        "the emit command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let module = std::fs::read_to_string(&module_path).expect("the module is written");
    assert!(
        module.contains("name: \"project/flat\""),
        "the module names its shader: {module}"
    );
    assert!(
        module.contains("pub const SHADER_INFO: ShaderInfo"),
        "the module carries the shader's info: {module}"
    );
    assert!(
        module.contains("fn fragment"),
        "the module carries the fragment stage: {module}"
    );

    let missing = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"))
        .args(["emit", "--name", "project/flat"])
        .arg("--vertex")
        .arg(&vertex)
        .arg("--fragment")
        .arg(project.root.join("absent.wgsl"))
        .output()
        .expect("the command runs");
    assert_eq!(
        missing.status.code(),
        Some(2),
        "a stage that does not read is a command that cannot run"
    );
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("absent.wgsl"),
        "the message names the stage it could not read"
    );
}
