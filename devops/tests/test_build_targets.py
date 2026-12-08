#!/usr/bin/env python3
"""
A project's build targets reach the build and the bundle.

PROTECTS: A build asked for by name builds the triple its embedded device config states, and the bundle it generates carries the profile that build draws with - so two embedded device configs that share one triple are still told apart.
TIER: static

REQUIREMENTS: Python 3.11+, PyYAML and the Rust toolchain (the settings resolver
              is a cargo binary, built on first use). No project is compiled.

DESCRIPTION
    A project lists its builds under `build_target_overrides:`, grouped by
    frontend, because a profile per triple cannot work: the ESP32-S3 with and
    without PSRAM both build for `xtensa-esp32s3-espidf`, and a host build has
    no triple at all. Each build names its embedded device config under `device:`, and the embedded device config
    folder's `embedded_device.yaml` states the triple and the chip.

    Nothing here reads those files itself: `core/build.py` and the bundle
    generator ask `pill_settings`, the one resolver, so this suite asserts what
    they do with its answer. Against a project written into a temporary
    directory it checks that:

      - a build resolves to its embedded device config's triple, its renderer, and the policy and
        fallbacks its own overlay sets;
      - two builds that share a triple are told apart by their embedded device config;
      - a build the project does not declare, a project still writing the old
        `targets:` shape, and a project setting a capability are each refused
        with a message naming what is wrong;
      - the bundle's config literal is built from the resolved profile;
      - the build picks the build's triple for cargo, swaps the name for it on
        the command line, and leaves a build that names no triple with no
        `--target` flag at all;
      - an embedded device target that names no embedded device config is refused, and a build
        carries its target's flash use limit;
      - the chip an embedded device build names comes from its embedded device config, and an embedded device that
        builds for another triple names none;
      - the capability check is asked about the project's own build, with no
        embedded device config folder named, and writes the plan where the bundle reads it;
        a desktop build runs no check and names no plan.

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
if str(DEVOPS_ROOT) not in sys.path:
    sys.path.insert(0, str(DEVOPS_ROOT))

GENERATOR_PATH = DEVOPS_ROOT / "tools" / "generate_shipping_bundle.py"
# The build half of the CLI, which the checks below drive directly.
from core import build  # noqa: E402

# A project with two builds on one triple, one on its own, and a host frontend
# whose shared settings name a panel size.
TARGETS_PROJECT = """\
modules:
  pill_rendering:
    enabled: true
  pill_software_renderer:
    enabled: true
build_target_overrides:
  standalone:
    general:
      modules:
        pill_software_renderer:
          max_resolution: [320, 240]
  embedded_device:
    targets:
      esp32_s3:
        device:
          embedded_device: xiao_esp32s3
        modules:
          pill_software_renderer:
            accept_fallbacks: [skip_fullscreen_pass]
            on_unsupported: refuse
      esp32_s3_psram:
        device:
          embedded_device: xiao_esp32s3_psram
        modules:
          pill_software_renderer:
            default_shading_method: gouraud
            max_resolution: [240, 280]
            surface_budget_bytes: 262144
      esp32_c6:
        device:
          embedded_device: xiao_esp32c6
          flash_use_limit_percent: 75
"""

# A project whose one embedded device target names no embedded device config, here or in `general:`.
NO_EMBEDDED_DEVICE_PROJECT = """\
modules:
  pill_rendering:
    enabled: true
  pill_software_renderer:
    enabled: true
build_target_overrides:
  embedded_device:
    targets:
      bare:
        modules:
          pill_software_renderer:
            on_unsupported: refuse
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


def refusal(build_targets, project: Path, build: str) -> str:
    """Returns the message the resolver refuses `build` with, or ""."""
    try:
        build_targets.resolve_build_target(project, build)
    except ValueError as error:
        return str(error)
    return ""


def main() -> int:
    build_targets = load_module("generate_shipping_bundle", GENERATOR_PATH)
    build_module = build
    failures = []

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        project = write_project(root / "declared", TARGETS_PROJECT)

        # The resolver is a cargo binary, so this suite asks it about a handful
        # of builds rather than once per assertion.
        s3 = build_targets.resolve_build_target(project, "embedded_device.esp32_s3")
        s3_psram = build_targets.resolve_build_target(project, "embedded_device.esp32_s3_psram")
        c6 = build_targets.resolve_build_target(project, "embedded_device.esp32_c6")
        host = build_targets.resolve_build_target(project, "standalone")

        expect(
            failures,
            "two builds on one triple are told apart by their embedded device config",
            s3["triple"] == s3_psram["triple"] == "xtensa-esp32s3-espidf"
            and s3["embedded_device"] == "xiao_esp32s3"
            and s3_psram["embedded_device"] == "xiao_esp32s3_psram",
        )
        expect(
            failures,
            "a build keeps the policy and the fallbacks its own overlay sets",
            s3["on_unsupported"] == "refuse"
            and s3["accept_fallbacks"] == ["skip_fullscreen_pass"]
            and s3_psram["on_unsupported"] == "degrade",
        )
        expect(
            failures,
            "a build names the renderer the project's modules link",
            c6["renderer"] == "pill_software_renderer",
        )
        expect(
            failures,
            "a build that names no embedded device config and no triple builds for the host",
            host["embedded_device"] is None and host["triple"] is None,
        )

        message = refusal(build_targets, project, "embedded_device.esp32_c3")
        expect(
            failures,
            "a build the project does not declare is refused, naming it",
            "esp32_c3" in message and "build_target_overrides" in message,
        )

        message = refusal(
            build_targets,
            write_project(
                root / "old-shape",
                "targets:\n  esp32_c6:\n    renderer: pill_software_renderer\n",
            ),
            "embedded_device.esp32_c6",
        )
        expect(
            failures,
            "a project still writing `targets:` is refused, naming the new key",
            "build_target_overrides" in message,
        )

        # A capability is what the hardware can do, so a project that writes one
        # does not get it: the embedded device config's value stands and the resolution says why.
        capability_project = write_project(
            root / "capability",
            "build_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6:\n"
            "        device:\n          embedded_device: xiao_esp32c6\n"
            "        modules:\n          pill_software_renderer:\n"
            "            shading_methods: [flat]\n",
        )
        report = build_targets.settings_tool.resolve_build(
            build_targets.repository_root(), capability_project, "embedded_device.esp32_c6"
        )
        refusals = [item for item in report.get("diagnostics") or [] if "capability" in item]
        expect(
            failures,
            "a capability a project tries to set is refused, naming the key",
            bool(refusals) and "shading_methods" in refusals[0],
        )
        expect(
            failures,
            "the embedded device config's value stands over the project's",
            report["settings"]["pill_software_renderer.shading_methods"]["value"] != ["flat"]
            and report["settings"]["pill_software_renderer.shading_methods"]["source"].startswith("embedded_device"),
        )

        # The bundle's profile comes from the same resolution: the literal it
        # builds is the resolved profile, with the build's own values on top of
        # the embedded device config's values.
        literal = build_targets.config_literal(
            build_targets.resolved_software_renderer_config(project, s3_psram)
        )
        expect(
            failures,
            "the bundle's config literal carries the build's own shading method and size",
            "default_shading_method: pill_software_renderer_profile::ShadingMethod::Gouraud" in literal
            and "max_resolution: (240, 280)" in literal
            and "surface_budget_bytes: Some(262144)" in literal
            and "pill_software_renderer_profile::RenderProfile {" in literal,
        )
        expect(
            failures,
            "the bundle's config literal carries the embedded device config's own capabilities",
            "pill_software_renderer_profile::DoubleBuffering::PsramFramebuffer" in literal,
        )
        expect(
            failures,
            "a build that names no embedded device config carries no software renderer config",
            build_targets.resolved_software_renderer_config(project, host) is None,
        )

        source = build_targets.build_build_target_source(s3)
        expect(
            failures,
            "the generated module names the build, its renderer, triple and policy",
            'pub const NAME: &str = "embedded_device.esp32_s3";' in source
            and 'pub const RENDERER: &str = "pill_software_renderer";' in source
            and 'pub const TRIPLE: Option<&str> = Some("xtensa-esp32s3-espidf");' in source
            and 'pub const ON_UNSUPPORTED: &str = "refuse";' in source
            and 'pub const ACCEPT_FALLBACKS: &[&str] = &["skip_fullscreen_pass"];' in source,
        )
        host_source = build_targets.build_build_target_source(host)
        expect(
            failures,
            "a build that names no triple emits None for it",
            "pub const TRIPLE: Option<&str> = None;" in host_source,
        )
        expect(
            failures,
            "a build that selects no target carries no target module",
            build_targets.build_build_target_source(None) == "",
        )

        with_module = build_targets.build_library_source(
            "pill_shipping_bundle",
            "Embedded device S3",
            [],
            "native",
            "p",
            build_targets.repository_root() / "build" / "pill_shipping_bundle",
            build_targets.repository_root() / "modules",
            build_target=s3,
            software_renderer_config=build_targets.resolved_software_renderer_config(project, s3),
        )
        without_module = build_targets.build_library_source(
            "pill_shipping_bundle",
            "Embedded device S3",
            [],
            "native",
            "p",
            build_targets.repository_root() / "build" / "pill_shipping_bundle",
            build_targets.repository_root() / "modules",
        )
        expect(
            failures,
            "a bundle generated for a build carries it, under its full spelling",
            "pub mod build_target {" in with_module
            and 'pub const NAME: &str = "embedded_device.esp32_s3";' in with_module,
        )
        expect(
            failures,
            "a bundle generated without one carries none",
            "pub mod build_target {" not in without_module,
        )

        # The build: a build's name is told from a triple by its frontend, and
        # is swapped for the triple cargo takes.
        expect(
            failures,
            "a build is told from a triple by its frontend",
            build_module.names_a_build_target("embedded_device.esp32_s3")
            and build_module.names_a_build_target("standalone")
            and not build_module.names_a_build_target("riscv32imac-esp-espidf"),
        )
        expect(
            failures,
            "the build's name is swapped for the triple on the command line",
            build_module.replace_target_argument(
                [
                    "--no-default-features",
                    "--target",
                    "embedded_device.esp32_s3",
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
            "a build that names no triple leaves no target flag",
            build_module.replace_target_argument(["--target=standalone", "--release"], None)
            == ["--release"],
        )

        request = build_module.resolve_build_request(
            [
                "--project",
                str(project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "embedded_device.esp32_c6",
            ]
        )
        expect(
            failures,
            "a build asked for by name builds the triple its embedded device config states",
            request.target == "riscv32imac-esp-espidf"
            and request.build_target == "embedded_device.esp32_c6"
            and request.shipping,
        )
        expect(
            failures,
            "the resolved arguments carry the triple, never the name",
            "riscv32imac-esp-espidf" in request.arguments
            and "embedded_device.esp32_c6" not in request.arguments,
        )

        host_request = build_module.resolve_build_request(
            [
                "--project",
                str(project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "standalone",
            ]
        )
        expect(
            failures,
            "a build that names no triple resolves to none",
            host_request.target is None
            and host_request.build_target == "standalone"
            and "--target" not in host_request.arguments
            and not any(
                argument.startswith("--target=") for argument in host_request.arguments
            ),
        )
        expect(
            failures,
            "an embedded device build carries its target's flash use limit, and a host build the default",
            request.flash_use_limit_percent == 75
            and host_request.flash_use_limit_percent
            == build_module.EMBEDDED_DEVICE_FLASH_BUDGET_PERCENT,
        )

        # An embedded device target with no embedded device config has no triple. Built anyway, it
        # would make a desktop executable under the embedded device target's name.
        no_embedded_device_project = write_project(root / "no-embedded-device", NO_EMBEDDED_DEVICE_PROJECT)
        try:
            build_module.resolve_build_request(
                [
                    "--project",
                    str(no_embedded_device_project),
                    "--no-default-features",
                    "--features",
                    "shipping",
                    "--target",
                    "embedded_device.bare",
                ]
            )
            no_embedded_device_message = ""
        except build_module.BuildRequestError as error:
            no_embedded_device_message = str(error)
        expect(
            failures,
            "an embedded device target that names no embedded device config is refused, naming `device.embedded_device`",
            "names no embedded device config" in no_embedded_device_message
            and "device.embedded_device" in no_embedded_device_message,
        )

        # The chip comes from the embedded device config: `riscv32imac-esp-espidf` fits three chips, and
        # `esp-idf-sys` refuses to guess, so the embedded device config for that triple
        # names it.
        identity = build_module.embedded_device_identity(
            build_targets.repository_root(), "xiao_esp32c6"
        )
        expect(
            failures,
            "an embedded device config states its own triple and chip",
            identity.get("triple") == "riscv32imac-esp-espidf"
            and identity.get("chip") == "esp32c6",
        )
        previous_embedded_device_config = os.environ.get(build_module.EMBEDDED_DEVICE_CONFIG_ENV)
        previous_mcu = os.environ.pop("MCU", None)
        try:
            os.environ[build_module.EMBEDDED_DEVICE_CONFIG_ENV] = "xiao_esp32c6"
            c6_environment = build_module.embedded_device_cargo_environment(
                build_targets.repository_root(),
                "riscv32imac-esp-espidf",
                root / "c6-target",
                build_module.EMBEDDED_DEVICE_PROFILE,
            )
            os.environ[build_module.EMBEDDED_DEVICE_CONFIG_ENV] = "xiao_esp32s3"
            other_triple = build_module.embedded_device_cargo_environment(
                build_targets.repository_root(),
                "riscv32imac-esp-espidf",
                root / "s3-target",
                build_module.EMBEDDED_DEVICE_PROFILE,
            )
        finally:
            if previous_embedded_device_config is None:
                os.environ.pop(build_module.EMBEDDED_DEVICE_CONFIG_ENV, None)
            else:
                os.environ[build_module.EMBEDDED_DEVICE_CONFIG_ENV] = previous_embedded_device_config
            if previous_mcu is not None:
                os.environ["MCU"] = previous_mcu
        expect(
            failures,
            "the embedded device build names the chip its embedded device config states",
            c6_environment.get("MCU") == "esp32c6",
        )
        expect(
            failures,
            "an embedded device that builds for another triple names no chip",
            "MCU" not in other_triple,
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
            def __init__(self, returncode, stdout=""):
                self.returncode = returncode
                self.stdout = stdout
                self.stderr = ""

        # The settings resolution a bundle carries is asked for before the
        # generator runs, and it is not what this suite is about: it answers
        # with an empty payload rather than consuming one of the queued answers.
        BAKED_SETTINGS = '{"entries":{}}'

        def fake_run(command, **kwargs):
            commands.append(command)
            if "baked" in command:
                return FakeCompleted(0, BAKED_SETTINGS)
            return FakeCompleted(answers.pop(0))

        # A project inside the repository, because the generator call takes a
        # path relative to it and a temporary folder may sit on another drive.
        # Its request is resolved before the stub goes in: resolving one asks
        # rustc for the host triple.
        scratch = (
            build_targets.repository_root() / "build" / "test_build_targets_scratch"
        )
        shipped_project = write_project(scratch, TARGETS_PROJECT)
        shipped = build_module.resolve_build_request(
            [
                "--project",
                str(shipped_project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "embedded_device.esp32_c6",
            ]
        )
        shipped_host = build_module.resolve_build_request(
            [
                "--project",
                str(shipped_project),
                "--no-default-features",
                "--features",
                "shipping",
                "--target",
                "standalone",
            ]
        )
        real_run = build_module.subprocess.run
        build_module.subprocess.run = fake_run
        try:
            answers[:] = [1, 0]
            stopped = build_module.generate_bundle(request)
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
                and build_module.SHADER_CHECK_PACKAGE in commands[0]
                and build_module.SHADER_CHECK_BIN in commands[0]
                and "--target" in commands[0]
                and commands[0][commands[0].index("--target") + 1] == "embedded_device.esp32_c6"
                and "--embedded-device-config" not in commands[0]
                and commands[0][commands[0].index("--project") + 1] == expected_tail
                and build_module.RESOLVED_PLAN_FILE
                in commands[0][commands[0].index("--plan") + 1],
            )

            commands.clear()
            answers[:] = [0, 1]
            try:
                built = build_module.generate_bundle(shipped)
            finally:
                shutil.rmtree(scratch, ignore_errors=True)
            # The settings resolution sits between the check and the
            # generator, so the generator is the last command of the three.
            expect(
                failures,
                "a target that meets its requirements reaches the generator, with the plan",
                built == 1
                and len(commands) == 3
                and "--resolved-plan" in commands[2]
                and build_module.RESOLVED_PLAN_FILE
                in commands[2][commands[2].index("--resolved-plan") + 1],
            )

            # A desktop build names a target but no embedded device config, so no check runs and
            # no plan is written. Naming the plan anyway would hand the generator
            # a file an earlier embedded device build left, or a missing one.
            commands.clear()
            answers[:] = [1]
            build_module.generate_bundle(shipped_host)
            expect(
                failures,
                "a desktop build runs no check and hands the generator no plan",
                len(commands) == 2
                and build_module.SHADER_CHECK_PACKAGE not in commands[0]
                and "--build-target" in commands[1]
                and "--resolved-plan" not in commands[1],
            )
        finally:
            build_module.subprocess.run = real_run

        plan_json = '{"target": "embedded_device.esp32_c6", "profile": {"name": "esp32c6"}, "materials": []}'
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
            "Embedded device C6",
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
            and 'pub const JSON: &str = r#"{"target": "embedded_device.esp32_c6"' in with_plan,
        )
        with_renderer = build_targets.build_library_source(
            "pill_shipping_bundle",
            "Embedded device C6",
            [],
            "native",
            "p",
            build_targets.repository_root() / "build" / "pill_shipping_bundle",
            build_targets.repository_root() / "modules",
            renderer="pill_software_renderer",
            resolved_plan_json=plan_json,
        )
        expect(
            failures,
            "the renderer is handed the plan its build resolved",
            "pill_software_renderer::set_build_plan(resolved_plan::JSON);"
            in with_renderer,
        )

        # Each embedded device config is built from the shared SDK settings plus its own: both S3
        # XIAO folders move the console to USB, only the PSRAM one turns PSRAM
        # on, and the default C6 embedded device must not inherit any of it, because the
        # C6 has no PSRAM.
        def overlay_for(triple: str, embedded_device: str) -> str:
            target_directory = root / f"overlay-{triple}-{embedded_device}"
            previous_embedded_device_config = os.environ.get(build_module.EMBEDDED_DEVICE_CONFIG_ENV)
            os.environ[build_module.EMBEDDED_DEVICE_CONFIG_ENV] = embedded_device
            try:
                written = build_module.write_embedded_device_sdkconfig_defaults(
                    build_targets.repository_root(), target_directory, triple, "release-embedded-device"
                )
            finally:
                # Restore the caller's embedded device so later checks see their own.
                if previous_embedded_device_config is None:
                    os.environ.pop(build_module.EMBEDDED_DEVICE_CONFIG_ENV, None)
                else:
                    os.environ[build_module.EMBEDDED_DEVICE_CONFIG_ENV] = previous_embedded_device_config
            return written.read_text(encoding="utf-8") if written else ""

        s3_overlay = overlay_for("xtensa-esp32s3-espidf", "xiao_esp32s3")
        s3_psram_overlay = overlay_for("xtensa-esp32s3-espidf", "xiao_esp32s3_psram")
        c6_overlay = overlay_for("riscv32imac-esp-espidf", build_module.DEFAULT_EMBEDDED_DEVICE_CONFIG)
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
