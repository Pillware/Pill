#!/usr/bin/env python3
"""
One command line: what `pill.py` runs, builds and refuses.

PROTECTS: The one command a project is run with, the build its target names, and the refusals that keep a command from meaning two things - so a renderer project, a headless project, the editor posture and each frontend are decided by the settings rather than by whoever typed the command.
TIER: static

REQUIREMENTS: Python 3.11+ and PyYAML; the Rust toolchain only for `settings`,
              which resolves through `pill_settings`. Every other check is
              `--print-command` or a refusal, so nothing is built.

DESCRIPTION
    `devops/tools/pill.py` turns a project directory into the command that runs
    or ships it, and the command has to agree with what the host reads from the
    same file. The ways it can come apart are worth pinning:

    - The window. A project that enables a renderer draws, so a `run` command
      carries the `rendering` feature; a project that enables none is headless,
      so it does not. `--headless` overrides both, which is how a project with a
      renderer runs on a machine with no GPU.
    - The posture. `--editor` starts the editor crate, `run --web` builds the
      page into the project's `build/web`, and `--print-command` prints the
      line instead of running it - which is what makes these checks cheap.
    - The build. `build` with no `--build-target` is a standalone ship; a
      build's artifact follows the frontend its target names.
    - The settings. `settings` with no project lists every declared setting;
      with one it prints the resolved values and where each came from.
    - The profiles. `build --rust-profile` reaches cargo as `--profile`, and
      `run --csharp-profile` reaches the host as `PILL__HOST__CSHARP_PROFILE`;
      a run that names none leaves the host to its `debug` default.

    These command lines are refused, each for a reason the person needs to
    hear: `build --editor`, `run --build-target` (a development run always
    uses the base settings), `run --web` with `--headless` or
    `--local_project_settings`, a target named `general`, cargo's `--target`,
    a C# project for `web`, `embedded_device` or `run --web`, a bare `--profile`,
    `run --rust-profile`, `--csharp-profile` for a Rust project, and a C#
    profile that is neither `debug` nor `release`.

    The module features are deliberately absent from a run command: the host
    writes each module's wrapper and its feature list comes from
    `modules.<module>.build`, so a command naming them would be a second,
    drifting source of truth.

USAGE
    python devops/tests/test_pill_cli.py

EXAMPLE USAGE
    python devops/tests/test_pill_cli.py
"""

from __future__ import annotations

import contextlib
import io
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import mock

import yaml

SUITES_DIRECTORY = Path(__file__).resolve().parent
DEVOPS_ROOT = SUITES_DIRECTORY.parent
if str(DEVOPS_ROOT) not in sys.path:
    sys.path.insert(0, str(DEVOPS_ROOT))

from core import cli as cli_module  # noqa: E402
from core.projects import (  # noqa: E402
    OFFICIAL_EXAMPLE_PROJECTS,
    REPOSITORY_ROOT,
    TEST_PROJECTS_ROOT,
)

PILL = DEVOPS_ROOT / "tools" / "pill.py"
RENDERING_PROJECT = OFFICIAL_EXAMPLE_PROJECTS["cube_rust"]
HEADLESS_PROJECT = OFFICIAL_EXAMPLE_PROJECTS["headless_rust"]
CUBE_DEVICE_PROJECT = REPOSITORY_ROOT / "examples" / "cube_esp32" / "cube_esp32_rust"
MANAGED_PROJECT = TEST_PROJECTS_ROOT / "managed"


def cli(*arguments: str) -> subprocess.CompletedProcess:
    """Runs `pill.py` with these arguments from the repository root."""
    return subprocess.run(
        [sys.executable, str(PILL), *arguments],
        cwd=str(REPOSITORY_ROOT),
        capture_output=True,
        text=True,
        timeout=120,
    )


def check(condition: bool, message: str, failures: list) -> None:
    """Records one failed expectation, printing it as it happens."""
    if condition:
        print(f"  [OK] {message}")
    else:
        print(f"  [FAIL] {message}")
        failures.append(message)


def print_command(project_root: Path, *flags: str) -> str:
    """The `run` command `pill.py` prints for `project_root`, or "" on failure."""
    completed = cli("run", str(project_root), "--print-command", *flags)
    if completed.returncode != 0:
        print(completed.stdout)
        print(completed.stderr)
        return ""
    return completed.stdout.strip()


def refused(*arguments: str) -> str:
    """The message `pill.py` refuses this line with, or "" when it accepts it."""
    completed = cli(*arguments)
    if completed.returncode == 0:
        return ""
    return (completed.stderr or completed.stdout).strip()


def check_project_path_is_required(failures: list) -> None:
    """`run` and `build` refuse a line with no project, before anything starts."""
    for command in ("run", "build"):
        completed = cli(command, "--print-command")
        check(
            completed.returncode != 0
            and "needs a project path" in completed.stderr,
            f"`{command}` with no project path is refused",
            failures,
        )
    unknown = cli("shipp", "somewhere")
    check(
        unknown.returncode != 0 and "is not a command" in unknown.stderr,
        "a command that does not exist is refused",
        failures,
    )


def check_window_follows_the_renderer(failures: list) -> None:
    """A project that enables a renderer carries the feature; a headless one does not."""
    drawing = print_command(RENDERING_PROJECT)
    headless = print_command(HEADLESS_PROJECT)
    check(
        "cargo run -p pill_standalone" in drawing and "--features rendering" in drawing,
        f"a project with a renderer draws: {drawing}",
        failures,
    )
    check(
        "cargo run -p pill_standalone" in headless and "--features" not in headless,
        f"a project with no module listed is headless: {headless}",
        failures,
    )
    check(
        f"PROJECT_PATH={RENDERING_PROJECT}" in drawing,
        "the command carries the project path the host reads",
        failures,
    )


def check_flags_choose_the_posture(failures: list) -> None:
    """`--headless`, `--editor` and `--web` change the command, nothing else."""
    headless_override = print_command(RENDERING_PROJECT, "--headless")
    check(
        "cargo run -p pill_standalone" in headless_override
        and "--features" not in headless_override,
        f"--headless drops the window from a project that enables a renderer: {headless_override}",
        failures,
    )
    editor = print_command(RENDERING_PROJECT, "--editor")
    check(
        "cargo run -p pill_editor" in editor and "--features" not in editor,
        f"--editor starts the editor crate, which needs no window feature: {editor}",
        failures,
    )
    callstack = print_command(
        RENDERING_PROJECT, "--editor", "--editor-ui-debugger-callstack"
    )
    check(
        "cargo run -p pill_editor" in callstack
        and "--features editor_ui_debugger_callstack" in callstack,
        f"--editor-ui-debugger-callstack adds egui's callstack feature: {callstack}",
        failures,
    )
    page = cli("run", str(RENDERING_PROJECT), "--web", "--print-command")
    check(
        page.returncode == 0
        and "--web" in page.stdout
        and "wasm-pack build --target web" in page.stdout
        and "--out-dir" in page.stdout
        and "--dev" in page.stdout,
        f"run --web prints the real wasm-pack line in development mode: {page.stdout.strip()}",
        failures,
    )


def check_build_defaults_to_standalone(failures: list) -> None:
    """`build` with no target is a standalone ship, and prints what it runs."""
    built = cli("build", str(RENDERING_PROJECT), "--print-command")
    check(
        built.returncode == 0
        and "cargo build --offline" in built.stdout
        and "--features shipping" in built.stdout,
        f"a build with no target prints a shipping cargo build line: {built.stdout.strip()}",
        failures,
    )
    check(
        "# from modules/" in built.stdout
        and "pill_settings -- baked" in built.stdout
        and "--resolved-settings" in built.stdout
        and "RUSTFLAGS" in built.stdout,
        f"a build prints every step, its folder and its environment: {built.stdout.strip()}",
        failures,
    )
    local = cli(
        "build",
        str(RENDERING_PROJECT),
        "--print-command",
        "--local_project_settings",
    )
    check(
        local.returncode == 0,
        "a build reads the local override when asked",
        failures,
    )
    forwarded = cli(
        "build",
        str(RENDERING_PROJECT),
        "--build-target",
        "standalone",
        "--features",
        "profiling",
        "--timings",
        "--print-command",
    )
    check(
        forwarded.returncode == 0
        and "--features shipping" in forwarded.stdout
        and "--features profiling" in forwarded.stdout
        and "--timings" in forwarded.stdout,
        f"a build forwards the cargo flags a measurement adds: {forwarded.stdout.strip()}",
        failures,
    )
    check(
        "takes no --features"
        in refused("run", str(RENDERING_PROJECT), "--features", "profiling"),
        "a run refuses cargo's --features: the host reads the features from the settings",
        failures,
    )
    package = cli(
        "build",
        str(RENDERING_PROJECT),
        "--build-target",
        "standalone",
        "-p",
        "pill_core",
        "--print-command",
    )
    check(
        package.returncode == 0 and "-p pill_core" in package.stdout,
        f"a build forwards one package to cargo: {package.stdout.strip()}",
        failures,
    )
    check(
        "takes no --no-wasm-opt"
        in refused("run", str(RENDERING_PROJECT), "--no-wasm-opt"),
        "a run refuses --no-wasm-opt: only a shipped page runs wasm-opt",
        failures,
    )


def check_the_refusals(failures: list) -> None:
    """Each refused line says why, and none of them runs anything."""
    message = refused("build", str(RENDERING_PROJECT), "--editor")
    check(
        "`build --editor` is refused" in message and "run --editor" in message,
        f"build --editor is refused: {message}",
        failures,
    )
    message = refused(
        "run",
        str(CUBE_DEVICE_PROJECT),
        "--editor",
        "--build-target",
        "embedded_device.esp32_c6",
    )
    check(
        "takes no --build-target" in message and "pill.py build" in message,
        f"run --build-target is refused: a development run uses the base settings: {message}",
        failures,
    )
    message = refused("run", str(RENDERING_PROJECT), "--web", "--headless", "--print-command")
    check(
        "`run --web` takes no --headless" in message,
        f"run --web --headless is refused: the page always draws: {message}",
        failures,
    )
    message = refused(
        "run", str(RENDERING_PROJECT), "--web", "--local_project_settings", "--print-command"
    )
    check(
        "`run --web` takes no --local_project_settings" in message,
        f"run --web --local_project_settings is refused: the page carries the base settings: {message}",
        failures,
    )
    message = refused("run", str(MANAGED_PROJECT), "--web", "--print-command")
    check(
        "has no CLR" in message and "without --web" in message,
        f"a C# project for run --web is refused: {message}",
        failures,
    )
    message = refused("build", str(RENDERING_PROJECT), "--build-target", "embedded_device.general")
    check(
        "is the frontend's shared settings" in message,
        f"a target named general is refused: {message}",
        failures,
    )
    message = refused(
        "build", str(RENDERING_PROJECT), "--target", "riscv32imac-esp-espidf"
    )
    check(
        "not with cargo's `--target`" in message,
        f"cargo's --target is refused: {message}",
        failures,
    )
    message = refused("build", str(RENDERING_PROJECT), "--web")
    check(
        "takes no --web" in message and "--build-target web" in message,
        f"`build --web` is refused, naming the build target: {message}",
        failures,
    )
    message = refused("build", str(RENDERING_PROJECT), "--headless")
    check(
        "takes no --headless" in message,
        f"`build --headless` is refused: only a run starts a host: {message}",
        failures,
    )
    message = refused("build", str(MANAGED_PROJECT), "--build-target", "web")
    check(
        "has no CLR" in message,
        f"a C# project for web is refused: {message}",
        failures,
    )
    message = refused(
        "build", str(MANAGED_PROJECT), "--build-target", "embedded_device"
    )
    check(
        "has no CLR" in message,
        f"a C# project for an embedded device build is refused: {message}",
        failures,
    )


def check_the_profiles(failures: list) -> None:
    """Each language's profile reaches the tool that builds it, and only that."""
    rust_profile = cli(
        "build", str(RENDERING_PROJECT), "--rust-profile", "release-fast", "--print-command"
    )
    check(
        rust_profile.returncode == 0
        and "--profile release-fast" in rust_profile.stdout
        and "--release" not in rust_profile.stdout,
        f"build --rust-profile replaces cargo's --release: {rust_profile.stdout.strip()}",
        failures,
    )
    managed_default = print_command(MANAGED_PROJECT)
    check(
        managed_default != "" and "PILL__HOST__CSHARP_PROFILE" not in managed_default,
        f"a C# run with no profile leaves the host to its default: {managed_default}",
        failures,
    )
    managed_release = print_command(MANAGED_PROJECT, "--csharp-profile", "Release")
    check(
        "PILL__HOST__CSHARP_PROFILE=release" in managed_release,
        f"run --csharp-profile reaches the host as its setting's variable: {managed_release}",
        failures,
    )
    message = refused("build", str(RENDERING_PROJECT), "--profile", "release-fast")
    check(
        "--rust-profile" in message and "--csharp-profile" in message,
        f"a bare --profile is refused, naming both flags: {message}",
        failures,
    )
    message = refused("run", str(RENDERING_PROJECT), "--rust-profile", "release-fast")
    check(
        "takes no --rust-profile" in message and "cargo run" in message,
        f"run --rust-profile is refused, naming the cargo line: {message}",
        failures,
    )
    message = refused("run", str(RENDERING_PROJECT), "--csharp-profile", "debug")
    check(
        "needs a C# project" in message,
        f"--csharp-profile for a Rust project is refused: {message}",
        failures,
    )
    message = refused("run", str(MANAGED_PROJECT), "--csharp-profile", "fast")
    check(
        "must be debug or release" in message,
        f"a C# profile that names neither is refused: {message}",
        failures,
    )


def check_module_features_stay_out_of_the_command(failures: list) -> None:
    """The command names no module feature: the host's wrappers carry those."""
    with tempfile.TemporaryDirectory() as directory:
        project = Path(directory)
        (project / "project_settings.yaml").write_text(
            "name: \"Probe\"\n"
            "build_binary_name: \"Probe\"\n"
            "modules:\n"
            "  pill_rendering:\n"
            "    enabled: true\n"
            "  pill_renderer:\n"
            "    enabled: true\n"
            "    build:\n"
            "      ray_tracing: true\n",
            encoding="utf-8",
        )
        line = print_command(project)
    check(
        "--features rendering" in line and "ray_tracing" not in line,
        f"the build option stays off the command line: {line}",
        failures,
    )


def check_interrupt_exits_cleanly(failures: list) -> None:
    """Ctrl+C waits for the host, whose exit code says whether it left cleanly, and prints no traceback."""
    for host_exit_code, expected_status in ((0, 0), (1, 130)):
        check_interrupted_run(host_exit_code, expected_status, failures)


# Runs `pill.py run` on a stand-in host that Ctrl+C interrupts once.
def check_interrupted_run(host_exit_code: int, expected_status: int, failures: list) -> None:
    """Checks the launcher's status, its waiting and its output for one host exit code."""

    class InterruptedProcess:
        def __init__(self) -> None:
            self.wait_calls = 0

        def wait(self) -> int:
            self.wait_calls += 1
            if self.wait_calls == 1:
                raise KeyboardInterrupt
            return host_exit_code

    process = InterruptedProcess()
    stdout = io.StringIO()
    stderr = io.StringIO()
    with mock.patch.object(
        cli_module.run.subprocess, "Popen", return_value=process
    ):
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            status = cli_module.main(["run", str(RENDERING_PROJECT)])
    output = stderr.getvalue()
    check(
        status == expected_status,
        f"Ctrl+C on a host that exits with {host_exit_code} returns {expected_status}: got {status}",
        failures,
    )
    check(
        process.wait_calls == 2,
        f"Ctrl+C waits for the host to finish shutting down: waits={process.wait_calls}",
        failures,
    )
    check(
        "Traceback" not in output,
        f"Ctrl+C prints no traceback: {output!r}",
        failures,
    )


def check_settings_list(failures: list) -> None:
    """`settings` with no project prints one YAML document of every declaration."""
    completed = cli("settings")
    check(completed.returncode == 0, "settings runs without a project", failures)
    if completed.returncode != 0:
        print(completed.stderr)
        return
    check(
        "\033[" not in completed.stdout,
        "the settings list is plain when its output is piped, with no color codes",
        failures,
    )
    try:
        settings = yaml.safe_load(completed.stdout)
    except yaml.YAMLError as error:
        check(False, f"the settings list is valid YAML: {error}", failures)
        return
    check(isinstance(settings, dict), "the settings list is one YAML mapping", failures)
    if not isinstance(settings, dict):
        return
    host = settings.get("host") or {}
    check(
        host.get("hot_reloading") is True and (host.get("logging") or {}).get("targets") == {},
        "the host's own entries reach the list, groups included",
        failures,
    )
    check(
        host.get("csharp_profile") == "debug",
        "the host declares the C# profile, debug unless a project says otherwise",
        failures,
    )
    check(
        "name" in settings and "build_binary_name" in settings,
        "the project metadata keys reach the list",
        failures,
    )
    modules = settings.get("modules") or {}
    physics = modules.get("pill_physics") or {}
    check(
        physics.get("enabled") is False
        and isinstance((physics.get("physics") or {}).get("gravity_y"), float),
        "a module's PillSettings struct reaches the list, after its `enabled` switch",
        failures,
    )
    renderer_build = (modules.get("pill_renderer") or {}).get("build") or {}
    check(
        renderer_build.get("ray_tracing") is False,
        "a module's build options reach the list under `build`",
        failures,
    )
    overrides = settings.get("build_target_overrides") or {}
    check(
        {"standalone", "web", "embedded_device"} <= set(overrides),
        "the per-build overrides are grouped by frontend",
        failures,
    )
    check(
        "targets" not in settings,
        "the old `targets:` section is not offered",
        failures,
    )
    embedded_device = overrides.get("embedded_device") or {}
    device = (embedded_device.get("general") or {}).get("device") or {}
    check(
        "embedded_device" in device and device.get("flash_use_limit_percent") == 90,
        "an embedded device build names its embedded device config and its flash limit under `device:`",
        failures,
    )
    check(
        "<name>" in (embedded_device.get("targets") or {}),
        "an embedded device build's targets are documents under the frontend",
        failures,
    )
    check(
        "# The project's display name" in completed.stdout,
        "the metadata keys carry the descriptions their Rust declaration holds",
        failures,
    )
    with_project = cli("settings", str(RENDERING_PROJECT), "--build-target", "standalone")
    check(
        with_project.returncode == 0
        and "pill_renderer.enabled = true  # project_settings.yaml" in with_project.stdout
        and "#" in with_project.stdout,
        "settings with a project prints the resolved values and their sources",
        failures,
    )
    no_project_target = cli("settings", "--build-target", "standalone")
    check(
        no_project_target.returncode != 0
        and "no build target without a project" in no_project_target.stderr,
        "settings refuses a build target with no project to resolve",
        failures,
    )


def main() -> int:
    """Runs every CLI check; returns 0 when they all pass."""
    failures: list = []
    print("Pill CLI")
    check_project_path_is_required(failures)
    check_window_follows_the_renderer(failures)
    check_flags_choose_the_posture(failures)
    check_module_features_stay_out_of_the_command(failures)
    check_build_defaults_to_standalone(failures)
    check_the_refusals(failures)
    check_the_profiles(failures)
    check_interrupt_exits_cleanly(failures)
    check_settings_list(failures)
    print()
    if failures:
        print(f"FAILED: {len(failures)} check(s)")
        return 1
    print("PASS: the CLI runs, ships and describes the project the settings ask for.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
