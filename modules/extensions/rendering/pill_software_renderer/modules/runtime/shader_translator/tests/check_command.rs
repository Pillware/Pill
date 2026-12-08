//! Proves the check command keeps its promise to the build: a report on
//! stdout, and a non-zero exit when the target refuses.
//!
//! # Responsibilities
//!
//! - Proves the command reads a project's assets through the scan and prints
//!   one finding per requirement.
//! - Proves a target that refuses a requirement exits non-zero, which is what
//!   stops a shipping build, and one that can meet it exits zero.
//! - Proves the resolved plan is written where the bundle reads it, and that a
//!   command that cannot run fails instead of reporting a pass.
//! - Proves a target's limits come from the one settings resolution: a build the
//!   project does not declare, or a project still writing `targets:`, is a
//!   command that failed.

// Standard library
use std::path::{Path, PathBuf};
use std::process::Command;

/// A scratch project on disk, removed when the test ends.
struct Project {
    /// The folder the command reads.
    root: PathBuf,
}

impl Project {
    /// A scratch project with one fullscreen pass, which the C6 profile does not
    /// run.
    ///
    /// Each test passes its own folder name, because the tests run in parallel
    /// and a shared folder would be deleted by whichever finished first.
    fn with_fullscreen_pass(name: &str) -> Project {
        let root = std::env::temp_dir().join(format!("pill_check_cli_{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("res")).expect("a scratch project");
        std::fs::write(
            root.join("project_settings.yaml"),
            "modules:\n  pill_software_renderer:\n    enabled: true\n\
             build_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6:\n\
             \x20       device:\n          embedded_device: esp32_c6_devkitc_1_n8\n\
             \x20       modules:\n          pill_software_renderer:\n\
             \x20           on_unsupported: refuse\n\
             \x20     lenient:\n        device:\n          embedded_device: esp32_c6_devkitc_1_n8\n\
             \x20       modules:\n          pill_software_renderer:\n\
             \x20           accept_fallbacks: [skip_fullscreen_pass]\n",
        )
        .expect("a settings file");
        std::fs::write(
            root.join("res/bloom.render_pass"),
            "asset:\n  enabled: true\n  kind: Fullscreen\n  target: Surface\n  target_scale: 1\n  extra_targets: []\n  shader: null\n",
        )
        .expect("a pass");
        Project { root }
    }

    /// Runs the check command against one of this project's builds, returning
    /// the exit code, stdout and the plan file's text.
    fn check(&self, build_target: &str) -> (i32, String, String) {
        let plan_path = self.root.join(format!("plan-{build_target}.json"));
        let output = self.run_check_command(build_target, Some(&plan_path));
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let plan_text = std::fs::read_to_string(&plan_path).unwrap_or_default();
        (output.status.code().unwrap_or(-1), stdout, plan_text)
    }

    /// Runs the check command, optionally writing the plan.
    fn run_check_command(
        &self,
        build_target: &str,
        plan_path: Option<&Path>,
    ) -> std::process::Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"));
        command
            .arg("check")
            .arg("--project")
            .arg(&self.root)
            .arg("--target")
            .arg(build_target);
        if let Some(plan_path) = plan_path {
            command.arg("--plan").arg(plan_path);
        }
        command.output().expect("the command runs")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A target that refuses a requirement exits non-zero and writes its resolved
/// plan. The same project on a target that accepts the fallback exits zero and
/// reports the pass as degraded.
#[test]
fn a_refused_requirement_exits_non_zero_and_writes_the_plan() {
    let project = Project::with_fullscreen_pass("refused");
    let (exit_code, stdout, plan_text) = project.check("embedded_device.esp32_c6");

    assert!(
        stdout.contains("target embedded_device.esp32_c6 (profile esp32_c6_devkitc_1_n8)"),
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
    assert_ne!(exit_code, 0, "a refusal is a non-zero exit: {stdout}");
    assert!(
        plan_text.contains("\"target\": \"embedded_device.esp32_c6\""),
        "the resolved plan names the target: {plan_text}"
    );
    assert!(
        plan_text.contains("res/bloom.render_pass"),
        "the resolved plan names the pass: {plan_text}"
    );

    let (accepted_exit_code, accepted_stdout, accepted_plan_text) =
        project.check("embedded_device.lenient");
    assert_eq!(
        accepted_exit_code, 0,
        "a target that accepts the fallback degrades instead: {accepted_stdout}"
    );
    assert!(
        accepted_stdout.contains("degraded"),
        "the report says what was degraded: {accepted_stdout}"
    );
    assert!(
        !accepted_plan_text.is_empty(),
        "the plan is written for a target that degrades too"
    );
}

/// A build the project does not declare fails the command, naming it, rather
/// than reporting on a target that does not exist.
#[test]
fn an_undeclared_build_fails_the_command() {
    let project = Project::with_fullscreen_pass("unknown_target");
    let output = project.run_check_command("embedded_device.elsewhere", None);

    assert_eq!(output.status.code(), Some(2), "a broken command exits 2");
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("elsewhere"),
        "the message names the missing build: {message}"
    );
}

/// A project that still writes the old `targets:` shape fails the command. The
/// check reads one resolution, and that resolution refuses the old shape.
#[test]
fn a_project_still_writing_targets_fails_the_command() {
    let project = Project::with_fullscreen_pass("legacy_shape");
    std::fs::write(
        project.root.join("project_settings.yaml"),
        "targets:\n  esp32_c6:\n    embedded_device: esp32_c6_devkitc_1_n8\n    renderer: pill_software_renderer\n",
    )
    .expect("the old shape");

    let output = project.run_check_command("embedded_device.esp32_c6", None);

    assert_eq!(
        output.status.code(),
        Some(2),
        "a check that cannot resolve exits 2"
    );
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("build_target_overrides"),
        "the message names the key that replaced it: {message}"
    );
}

/// The emit command writes one shader's generated module, which is what a
/// bundle links beside the built-in ones, and fails when a stage does not read.
#[test]
fn the_emit_command_writes_a_shaders_module() {
    let project = Project::with_fullscreen_pass("emit");
    let vertex_path = project.root.join("vertex.wgsl");
    let fragment_path = project.root.join("fragment.wgsl");
    std::fs::write(
        &vertex_path,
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
        &fragment_path,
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
        .arg(&vertex_path)
        .arg("--fragment")
        .arg(&fragment_path)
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
    let module_text = std::fs::read_to_string(&module_path).expect("the module is written");
    assert!(
        module_text.contains("name: \"project/flat\""),
        "the module names its shader: {module_text}"
    );
    assert!(
        module_text.contains("pub const SHADER_INFO: ShaderInfo"),
        "the module carries the shader's info: {module_text}"
    );
    assert!(
        module_text.contains("fn fragment"),
        "the module carries the fragment stage: {module_text}"
    );

    let missing_stage_output = Command::new(env!("CARGO_BIN_EXE_pill_shader_check"))
        .args(["emit", "--name", "project/flat"])
        .arg("--vertex")
        .arg(&vertex_path)
        .arg("--fragment")
        .arg(project.root.join("absent.wgsl"))
        .output()
        .expect("the command runs");
    assert_eq!(
        missing_stage_output.status.code(),
        Some(2),
        "a stage that does not read is a command that cannot run"
    );
    assert!(
        String::from_utf8_lossy(&missing_stage_output.stderr).contains("absent.wgsl"),
        "the message names the stage it could not read"
    );
}
