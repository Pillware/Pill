#!/usr/bin/env python3
"""
A project's `targets:` map reaches the build and the bundle.

PROTECTS: A build asked for a target by name builds that target's triple, and the bundle it generates carries the profile that target draws with - so two boards that share one triple are still told apart.
TIER: static

REQUIREMENTS: Python 3.8+ and PyYAML (both scripts read the settings with it). No build runs.

DESCRIPTION
    A project lists its targets in a top-level `targets:` map, keyed by a name
    it chooses, because a profile per triple cannot work: the ESP32-S3 with and
    without PSRAM both build for `xtensa-esp32s3-espidf`, and a desktop target
    could pick the processor renderer. `build_shipping.py --target <name>`
    builds one of them and the generator writes it into the bundle.

    This suite imports `devops/tools/generate_shipping_bundle.py` and
    `devops/ci_cd/build_shipping.py` and asserts, against a project written into
    a temporary directory:

      - two targets that share a triple both load, and each keeps its own
        profile and overrides;
      - an unknown key inside a target, an unknown override, an unknown
        `on_unsupported` and an unknown `default_tier` are each refused with a
        message naming the target and the key that is wrong;
      - a `targets:` value that is not a mapping is refused;
      - the generated `build_target` module names the profile, the renderer, the
        triple, the accepted fallbacks and the overrides, and a target that
        names no profile emits `None` for both;
      - the build picks a declared target's triple for cargo, swaps the name for
        it on the command line, and leaves a target that builds for the host
        with no `--target` flag at all;
      - a name the project does not declare is not a target, and the generator
        refuses to bake it.

USAGE
  python devops/tests/test_build_targets.py

EXAMPLE USAGE
  python devops/tests/test_build_targets.py

--- SCRIPT ---
"""

import importlib.util
import os
import shutil
import sys
import tempfile
from pathlib import Path

DEVOPS_ROOT = Path(__file__).resolve().parent.parent

GENERATOR_PATH = DEVOPS_ROOT / "tools" / "generate_shipping_bundle.py"
BUILD_SHIPPING_PATH = DEVOPS_ROOT / "ci_cd" / "build_shipping.py"

# A project with two targets on one triple, one target on its own, and a
# desktop target that names no triple.
TARGETS_PROJECT = """\
targets:
  board_s3:
    triple: xtensa-esp32s3-espidf
    board: xiao_esp32s3
    renderer: pill_software_renderer
    accept_fallbacks: [skip_fullscreen_pass]
    on_unsupported: refuse
  board_s3_psram:
    triple: xtensa-esp32s3-espidf
    board: xiao_esp32s3_psram
    renderer: pill_software_renderer
    profile_overrides:
      default_tier: gouraud
      max_resolution: [240, 280]
      surface_budget_bytes: 262144
  board_c6:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
  desktop:
    renderer: pill_renderer
"""


def load_module(name: str, path: Path):
    """Imports a devops script by path: neither lives in an importable package."""
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def write_project(directory: Path, settings: str) -> Path:
    """Writes one `project_settings.yaml` and returns the project's root."""
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "project_settings.yaml").write_text(settings, encoding="utf-8")
    return directory


def expect(failures: list, description: str, ok: bool) -> None:
    print(f"  [{'PASS' if ok else 'FAIL'}] {description}")
    if not ok:
        failures.append(description)


def refusal(build_targets, settings: str, directory: Path) -> str:
    """Returns the message the generator refuses `settings` with, or ""."""
    project = write_project(directory, settings)
    try:
        build_targets.load_build_targets(project)
    except ValueError as error:
        return str(error)
    return ""


def main() -> int:
    build_targets = load_module("generate_shipping_bundle", GENERATOR_PATH)
    build_shipping = load_module("build_shipping", BUILD_SHIPPING_PATH)
    failures = []

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        project = write_project(root / "declared", TARGETS_PROJECT)

        targets = build_targets.load_build_targets(project)
        expect(failures, "every declared target loads", len(targets) == 4)
        expect(
            failures,
            "two targets on one triple are told apart by their board",
            targets["board_s3"]["triple"] == targets["board_s3_psram"]["triple"]
            and targets["board_s3"]["board"] == "xiao_esp32s3"
            and targets["board_s3_psram"]["board"] == "xiao_esp32s3_psram",
        )
        expect(
            failures,
            "a target keeps its policy and the fallbacks it accepts",
            targets["board_s3"]["on_unsupported"] == "refuse"
            and targets["board_s3"]["accept_fallbacks"] == ["skip_fullscreen_pass"]
            and targets["desktop"].get("board") is None,
        )
        expect(
            failures,
            "a target that names no triple builds for the host",
            targets["desktop"]["triple"] is None,
        )

        message = refusal(
            build_targets,
            "targets:\n  board_s3:\n    renderer: pill_software_renderer\n"
            "    rendrer: pill_renderer\n",
            root / "unknown-key",
        )
        expect(
            failures,
            "an unknown key is refused with the target and the key",
            "board_s3" in message and "rendrer" in message,
        )

        message = refusal(
            build_targets,
            "targets:\n  board_c6:\n    renderer: x\n    profile_overrides:\n"
            "      tier: flat\n",
            root / "unknown-override",
        )
        expect(
            failures,
            "an unknown override is refused with the target and the limit",
            "board_c6" in message and "tier" in message,
        )

        # A board is the folder whose SDK settings an embedded build reads, so a
        # device target may name one and a host target may not.
        message = refusal(
            build_targets,
            "targets:\n  board_c6:\n    renderer: x\n    board: xiao_esp32c6\n",
            root / "board-on-host",
        )
        expect(
            failures,
            "a board on a target that builds for the host is refused",
            "board_c6" in message and "host" in message,
        )

        message = refusal(
            build_targets,
            "targets:\n  board_c6:\n    triple: riscv32imac-esp-espidf\n"
            "    renderer: x\n    board: not-a-board\n",
            root / "missing-board",
        )
        expect(
            failures,
            "a board folder that does not exist is refused by name",
            "board_c6" in message and "not-a-board" in message,
        )

        devkit = build_targets.load_build_targets(
            write_project(
                root / "board-declared",
                "targets:\n  board_c6:\n    triple: riscv32imac-esp-espidf\n"
                "    renderer: x\n    board: xiao_esp32c6\n",
            )
        )
        expect(
            failures,
            "a device target keeps the board it names",
            devkit["board_c6"]["board"] == "xiao_esp32c6",
        )

        message = refusal(
            build_targets,
            "targets:\n  board_c6:\n    renderer: x\n    on_unsupported: warn\n",
            root / "unknown-policy",
        )
        expect(
            failures,
            "an unknown policy is refused with its value",
            "board_c6" in message and "warn" in message,
        )

        message = refusal(
            build_targets,
            "targets:\n  board_c6:\n    renderer: x\n    profile_overrides:\n"
            "      surface_budget_bytes: lots\n",
            root / "surface-budget-not-a-number",
        )
        expect(
            failures,
            "a surface budget that is not a number is refused with the limit",
            "board_c6" in message and "surface_budget_bytes" in message,
        )

        message = refusal(
            build_targets,
            "targets:\n  board_c6:\n    renderer: x\n    profile_overrides:\n"
            "      default_tier: pixel\n",
            root / "unknown-tier",
        )
        expect(
            failures,
            "an unknown default tier is refused with its value",
            "board_c6" in message and "pixel" in message,
        )

        message = refusal(
            build_targets,
            "targets:\n  - board_c6\n",
            root / "not-a-mapping",
        )
        expect(
            failures,
            "a targets section that is not a mapping is refused",
            "mapping" in message,
        )

        try:
            build_targets.selected_build_target(project, "board_c3")
            selected_refusal = ""
        except ValueError as error:
            selected_refusal = str(error)
        expect(
            failures,
            "the generator refuses to bake a target the project does not declare",
            "board_c3" in selected_refusal,
        )

        source = build_targets.build_build_target_source(
            build_targets.selected_build_target(project, "board_s3_psram")
        )
        expect(
            failures,
            "the generated module names the target, its renderer, triple and policy",
            'pub const NAME: &str = "board_s3_psram";' in source
            and 'pub const RENDERER: &str = "pill_software_renderer";' in source
            and 'pub const TRIPLE: Option<&str> = Some("xtensa-esp32s3-espidf");'
            in source
            and 'pub const ON_UNSUPPORTED: &str = "degrade";' in source,
        )
        profile_source = build_targets.build_static_profile_field(
            build_targets.selected_build_target(project, "board_s3_psram"),
            build_targets.resolved_render_profile(
                build_targets.selected_build_target(project, "board_s3_psram")
            ),
        )
        expect(
            failures,
            "the bundle carries the board's whole profile with the overrides applied",
            'name: "esp32s3_psram".to_string()' in profile_source
            and "pill_renderer_api::profile::ShadingTier::Gouraud" in profile_source
            and "max_resolution: (240, 280)" in profile_source
            and "surface_budget_bytes: Some(262144)" in profile_source
            and "pill_renderer_api::profile::RenderProfile {" in profile_source,
        )
        expect(
            failures,
            "the board decides the profile, not the target",
            "pill_renderer_api::profile::DoubleBuffering::PsramFramebuffer"
            in profile_source,
        )
        expect(
            failures,
            "the generated module carries the accepted fallbacks",
            'pub const ACCEPT_FALLBACKS: &[&str] = &["skip_fullscreen_pass"];'
            in build_targets.build_build_target_source(
                build_targets.selected_build_target(project, "board_s3")
            ),
        )
        desktop_source = build_targets.build_build_target_source(
            build_targets.selected_build_target(project, "desktop")
        )
        expect(
            failures,
            "a target that names no triple emits None for it and no profile",
            "pub const TRIPLE: Option<&str> = None;" in desktop_source
            and build_targets.build_static_profile_field(
                build_targets.selected_build_target(project, "desktop"),
                build_targets.resolved_render_profile(
                    build_targets.selected_build_target(project, "desktop")
                ),
            )
            == "None",
        )
        expect(
            failures,
            "a build that selects no target carries no target module",
            build_targets.build_build_target_source(None) == "",
        )

        selected = build_targets.selected_build_target(project, "board_s3")
        with_module = build_targets.build_library_source(
            "pill_shipping_bundle",
            "Board S3",
            [],
            "native",
            "p",
            build_targets.repository_root() / "build" / "pill_shipping_bundle",
            build_targets.repository_root() / "modules",
            build_target=selected,
        )
        without_module = build_targets.build_library_source(
            "pill_shipping_bundle",
            "Board S3",
            [],
            "native",
            "p",
            build_targets.repository_root() / "build" / "pill_shipping_bundle",
            build_targets.repository_root() / "modules",
        )
        expect(
            failures,
            "a bundle generated for a target carries its module",
            "pub mod build_target {" in with_module
            and 'pub const NAME: &str = "board_s3";' in with_module,
        )
        expect(
            failures,
            "a bundle generated without one carries none",
            "pub mod build_target {" not in without_module,
        )

        expect(
            failures,
            "the build finds a declared target's triple",
            build_shipping.build_target_triple(
                build_shipping.declared_build_target(project, "board_s3_psram")
            )
            == "xtensa-esp32s3-espidf",
        )
        expect(
            failures,
            "a name the project does not declare is not a target",
            build_shipping.declared_build_target(project, "board_c3") is None,
        )
        expect(
            failures,
            "a target that builds for the host keeps its entry and names no triple",
            build_shipping.declared_build_target(project, "desktop") is not None
            and build_shipping.build_target_triple(
                build_shipping.declared_build_target(project, "desktop")
            )
            is None,
        )
        expect(
            failures,
            "the name is swapped for the triple on the command line",
            build_shipping.replace_target_argument(
                [
                    "--no-default-features",
                    "--target",
                    "board_s3",
                    "--features",
                    "shipping",
                ],
                "xtensa-esp32s3-espidf",
            )
            == [
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "xtensa-esp32s3-espidf",
            ],
        )
        expect(
            failures,
            "a target that builds for the host leaves no target flag",
            build_shipping.replace_target_argument(
                ["--target=desktop", "--release"], None
            )
            == ["--release"],
        )

        request = build_shipping.resolve_build_request(
            [
                "--project",
                str(project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "board_c6",
            ]
        )
        expect(
            failures,
            "a build asked for a target by name builds that target's triple",
            request.target == "riscv32imac-esp-espidf"
            and request.build_target == "board_c6"
            and request.shipping,
        )
        expect(
            failures,
            "the resolved arguments carry the triple, never the name",
            "riscv32imac-esp-espidf" in request.arguments
            and "board_c6" not in request.arguments,
        )

        host_request = build_shipping.resolve_build_request(
            [
                "--project",
                str(project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "desktop",
            ]
        )
        expect(
            failures,
            "a target that builds for the host resolves to no triple",
            host_request.target is None
            and host_request.build_target == "desktop"
            and "--target" not in host_request.arguments
            and not any(
                argument.startswith("--target=") for argument in host_request.arguments
            ),
        )

        # The capability check runs before anything is generated or compiled:
        # `generate_bundle` asks `pill_shader_check` about the target and stops
        # on a non-zero answer, so a refused requirement never reaches the
        # generator or cargo. The check subprocess is stubbed here - the command
        # itself is proven by the translator crate's own test - so this suite
        # stays a static check.
        commands = []
        answers = []

        class FakeCompleted:
            def __init__(self, returncode):
                self.returncode = returncode

        def fake_run(command, **kwargs):
            commands.append(command)
            return FakeCompleted(answers.pop(0))

        # A project inside the repository, because the generator call takes a
        # path relative to it and a temporary folder may sit on another drive.
        # Its request is resolved before the stub goes in: resolving one asks
        # rustc for the host triple.
        scratch = (
            build_targets.repository_root() / "build" / "test_build_targets_scratch"
        )
        shipped_project = write_project(scratch, TARGETS_PROJECT)
        shipped = build_shipping.resolve_build_request(
            [
                "--project",
                str(shipped_project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "board_c6",
            ]
        )
        real_run = build_shipping.subprocess.run
        build_shipping.subprocess.run = fake_run
        try:
            answers[:] = [1, 0]
            stopped = build_shipping.generate_bundle(request)
            expected_tail = str(project)
            expect(
                failures,
                "a refused requirement stops the build before the generator runs",
                stopped == 1 and len(commands) == 1,
            )
            expect(
                failures,
                "the check is asked about the project's own target, and writes the plan",
                commands
                and commands[0][:3] == ["cargo", "run", "--quiet"]
                and build_shipping.SHADER_CHECK_PACKAGE in commands[0]
                and build_shipping.SHADER_CHECK_BIN in commands[0]
                and "--target" in commands[0]
                and commands[0][commands[0].index("--target") + 1] == "board_c6"
                and commands[0][commands[0].index("--project") + 1] == expected_tail
                and build_shipping.RESOLVED_PLAN_FILE
                in commands[0][commands[0].index("--plan") + 1],
            )

            commands.clear()
            answers[:] = [0, 1]
            try:
                built = build_shipping.generate_bundle(shipped)
            finally:
                shutil.rmtree(scratch, ignore_errors=True)
            expect(
                failures,
                "a target that meets its requirements reaches the generator, with the plan",
                built == 1
                and len(commands) == 2
                and "--resolved-plan" in commands[1]
                and build_shipping.RESOLVED_PLAN_FILE
                in commands[1][commands[1].index("--resolved-plan") + 1],
            )
        finally:
            build_shipping.subprocess.run = real_run

        plan_json = '{"target": "board_c6", "profile": {"name": "esp32c6"}, "materials": []}'
        plan_source = build_targets.build_resolved_plan_source(plan_json)
        expect(
            failures,
            "the generated plan module carries the check's JSON",
            "pub mod resolved_plan {" in plan_source
            and f'pub const JSON: &str = r#"{plan_json}"#;' in plan_source,
        )
        expect(
            failures,
            "a build that ran no check carries no plan module",
            build_targets.build_resolved_plan_source("") == "",
        )
        plan_file = root / "resolved_plan.json"
        plan_file.write_text(plan_json, encoding="utf-8")
        expect(
            failures,
            "the plan is read from the file the check wrote",
            build_targets.load_resolved_plan(root, str(plan_file)) == plan_json,
        )
        try:
            build_targets.load_resolved_plan(root, str(root / "absent.json"))
            missing_plan = ""
        except ValueError as error:
            missing_plan = str(error)
        expect(
            failures,
            "a plan the check never wrote is refused, not dropped",
            "absent.json" in missing_plan,
        )
        with_plan = build_targets.build_library_source(
            "pill_shipping_bundle",
            "Board C6",
            [],
            "native",
            "p",
            build_targets.repository_root() / "build" / "pill_shipping_bundle",
            build_targets.repository_root() / "modules",
            resolved_plan_json=plan_json,
        )
        expect(
            failures,
            "a bundle generated with a plan carries it",
            "pub mod resolved_plan {" in with_plan
            and 'pub const JSON: &str = r#"{"target": "board_c6"' in with_plan,
        )

        # Each board is built from the shared SDK settings plus its own: both S3
        # XIAO folders move the console to USB, only the PSRAM one turns PSRAM
        # on, and the default C6 board must not inherit any of it, because the
        # C6 has no PSRAM.
        def overlay_for(triple: str, board: str) -> str:
            target_directory = root / f"overlay-{triple}-{board}"
            previous_board = os.environ.get(build_shipping.EMBEDDED_BOARD_ENV)
            os.environ[build_shipping.EMBEDDED_BOARD_ENV] = board
            try:
                written = build_shipping.write_embedded_sdkconfig_defaults(
                    build_targets.repository_root(), target_directory, triple, "release-embedded"
                )
            finally:
                # Restore the caller's board so later checks see their own.
                if previous_board is None:
                    os.environ.pop(build_shipping.EMBEDDED_BOARD_ENV, None)
                else:
                    os.environ[build_shipping.EMBEDDED_BOARD_ENV] = previous_board
            return written.read_text(encoding="utf-8") if written else ""

        s3_overlay = overlay_for("xtensa-esp32s3-espidf", "xiao_esp32s3")
        s3_psram_overlay = overlay_for("xtensa-esp32s3-espidf", "xiao_esp32s3_psram")
        c6_overlay = overlay_for("riscv32imac-esp-espidf", build_shipping.EMBEDDED_DEFAULT_BOARD)
        expect(
            failures,
            "the S3 XIAO build moves its console to USB and leaves PSRAM off",
            "CONFIG_SPIRAM" not in s3_overlay
            and "CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y" in s3_overlay
            and "CONFIG_ESP_MAIN_TASK_STACK_SIZE=32768" in s3_overlay,
        )
        expect(
            failures,
            "the S3 XIAO PSRAM build turns PSRAM on and moves its console to USB",
            "CONFIG_SPIRAM=y" in s3_psram_overlay
            and "CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y" in s3_psram_overlay
            and "CONFIG_ESP_MAIN_TASK_STACK_SIZE=32768" in s3_psram_overlay,
        )
        expect(
            failures,
            "the C6 build takes the shared settings and no PSRAM",
            "CONFIG_SPIRAM" not in c6_overlay
            and "CONFIG_ESP_CONSOLE_UART_TX_GPIO=16" in c6_overlay,
        )

    if failures:
        print(f"\n{len(failures)} check(s) failed")
        return 1
    print("\nall checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
