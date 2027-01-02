#!/usr/bin/env python3
"""
PillMark benchmark: the traced-lighting shot - its frame time and the noise in its picture.

REQUIREMENTS
  - Python 3.11+
  - The Rust toolchain on PATH (the shipping binary is built before it is measured)
  - A GPU that traces rays, a desktop session, and Windows for the window capture

DESCRIPTION
    Runs `examples/rendering/traced_lighting_rust` - the shot built for the
    renderer's ray tracing path: a rough floor with a pole, a cube, a corner of
    two walls, three metal spheres, a metal panel, an emissive panel, a
    single-sided quad and an orbiting box, lit by three directional lights.

    The timing half is the `pills_windowed` shape: the shipping binary is built
    with `rendering` in a release profile, an uncapped present mode and the
    renderer's GPU profiling baked into the build; capture export needs no
    profiling feature, and the run records that as `profiling_feature=off`. From
    the engine's capture export one sample per repetition is one
    `--window-seconds` window of frames: the loop's period (one frame's start to
    the next: the rate the shot runs at), the engine frame and its percentiles.

    The picture half reads a window back with `PrintWindow`
    (`pill-mark/core/window_capture.py`). In every mode it does so on the
    development host (`pill.py run`): a shipping binary of this renderer logs
    its frames and reports its metrics, but its window reads back as one flat
    colour on this desktop, so the shipping binary is timed only and the
    picture is captured from the host, which draws the same project with the
    same renderer. Per repetition it takes `--captures` frames
    `--capture-interval` seconds apart and records, for each named region of
    the fixed shot:

      noise        standard deviation of `luma - 5x5 box mean of luma`, on the
                   first capture, as a percentage of full luma scale. The
                   high-pass keeps gradients and edges out of the number, so it
                   measures the traced passes' speckle and not the scene.
      flicker      per-pixel standard deviation across the burst's captures,
                   averaged over the region: how much of the noise moves from
                   frame to frame.
      mean luma    the region's mean brightness, as a percentage of full luma
                   scale.

    The regions are fractions of the client area: `penumbra` around the pole's
    shadow tip, `crease` on the wall corner, `open_floor` on the floor patch
    under nothing, `metal_row` on the three spheres, and `static_floor` on the
    plain floor left of the orbit. The orbit and its shadow stay inside the
    `motion` region, which the metrics exclude.

    One PNG of the first capture is written beside the run's JSON, and the run
    refuses to record a black capture (a minimised window) or a burst whose
    frames never differ (a frozen picture) instead of measuring a stale image.
    `--render-graph` adds the render graph detail channel to the timing capture
    and keeps that capture in the run folder, attaching it beside the picture.

    `--capture-only` skips the shipping build and the timing windows and runs
    only the capture on the development host: the inner loop of a renderer
    change, with no release build to wait for.

USAGE
  python devops/benchmarks/scenarios/traced_lighting.py [shared options]
      [--project DIR] [--profile release|release-fast] [--window-seconds S]
      [--warmup-windows N] [--captures N] [--capture-interval S]
      [--render-graph] [--capture-only] [--skip-build]

EXAMPLE USAGE
  python devops/benchmarks/scenarios/traced_lighting.py
  python devops/benchmarks/scenarios/traced_lighting.py --render-graph --repetitions 2
  python devops/benchmarks/scenarios/traced_lighting.py --capture-only --label "after temporal"
  python devops/benchmarks/scenarios/traced_lighting.py --capture-only --setting sun_angular_radius_degrees=0
  python devops/benchmarks/scenarios/traced_lighting.py --capture-only --slow-pan --label "reflection pan"
  python devops/benchmarks/pill-mark.py run traced_lighting --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import os
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from typing import List

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner, shot_controls, window_capture  # noqa: E402
from core.host_logs import (  # noqa: E402
    HEARTBEAT_PATTERN,
    HOT_RELOAD_FINISHED_PATTERN,
    parse_surface_size,
)
from core.host_runs import (  # noqa: E402
    MEASURED_LOG_LEVEL,
    QUIET_HOST_SWITCHES,
    SHIPPING_PROFILES,
    build_shipping_binary,
    exclusive_host,
    resolve_project,
    restore_shipping_bundle_stub,
    shipping_artifact,
    shipping_environment,
)
from core.locations import (  # noqa: E402
    MODULES_ROOT,
    REPOSITORY_ROOT,
    SCRATCH_ROOT,
    repository_relative,
)
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    FRAME_CAPTURE_CHANNELS,
    MetricsExportReader,
    add_render_graph_detail_channel,
)
from core.processes import BenchmarkFailure, TimedProcess  # noqa: E402

# The frame-time metrics of a window are the ones the pills windowed benchmark
# records, so the two stay comparable.
from pills_iteration import WINDOWED_SETTINGS_OVERRIDES, _record_frame_window  # noqa: E402

DEFAULT_PROJECT = "examples/rendering/traced_lighting_rust"
# The window's title is the project's `name`, which the frontend prints as the
# window title.
WINDOW_TITLE = "Traced Lighting"
STARTUP_TIMEOUT_SECONDS = 900.0
PILL_SCRIPT = REPOSITORY_ROOT / "devops" / "tools" / "pill.py"
# The lines the dev host logs on its way up: the ray tracing provider is ready
# when the first arrives, and the window is only shown - and so only capturable
# - once the first frame has been presented.
TRACED_READY_TOKEN = "ray tracing | state="
FIRST_FRAME_TOKEN = "First frame presented"
CAPTURE_SETTLE_SECONDS = 2.0
# The timing capture's file name when it is kept in the run folder.
TIMING_CAPTURE_FILE_NAME = "metrics.jsonl"

# The named regions of the fixed shot, as `(left, top, right, bottom)` fractions
# of the client area. Every one lies on untextured material, so `noise` reads
# the traced lighting and not a texel pattern.
REGIONS = (
    # Around the tip of the pole's key shadow, where the penumbra is widest.
    ("penumbra", (0.075, 0.525, 0.2375, 0.6083)),
    # The wall corner and the box in it: the creases indirect light has to fill.
    ("crease", (0.11, 0.4167, 0.2875, 0.525)),
    # An open patch of floor with nothing above it.
    ("open_floor", (0.85, 0.6333, 0.9625, 0.7583)),
    # The three metal spheres and the panel behind them.
    ("metal_row", (0.52, 0.47, 0.80, 0.58)),
    # Plain floor left of the orbit: static and clear of the moving shadow.
    ("static_floor", (0.0625, 0.62, 0.2125, 0.75)),
)

# The region the orbiting box and its shadow stay inside. It is excluded from
# the noise and flicker metrics on purpose: the object moves every frame, so its
# pixels are not a noise measurement.
MOTION_REGION = (0.25, 0.6333, 0.71875, 0.9333)

# The pole-shadow transects: a fractional start point inside the shadow and a
# pixel-space direction pointing out across its edge. The base is close to the
# pole's foot and the tip is near the far end, so a real sun-disc penumbra is
# wider at the tip than at the base.
PENUMBRA_TRANSECTS = (
    ("base", (0.2861, 0.6231), (0.2134, -0.9770), 35.0),
    ("tip", (0.2125, 0.6289), (0.2134, -0.9770), 35.0),
)
SHOT_CONTROLS_RELATIVE = Path("src") / "shot_controls.rs"
HOT_RELOAD_TIMEOUT_SECONDS = 300.0


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The traced-lighting benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--profile",
        default="release",
        choices=SHIPPING_PROFILES,
        help="cargo release profile of the shipping build (default: release)",
    )
    parser.add_argument("--window-seconds", type=float, default=3.0, help="length of one timing window (default: 3)")
    parser.add_argument("--warmup-windows", type=int, default=2, help="timing windows discarded before recording (default: 2)")
    parser.add_argument("--captures", type=int, default=8, help="frames captured per repetition (default: 8)")
    parser.add_argument(
        "--capture-interval", type=float, default=0.1, help="seconds between two captures (default: 0.1)"
    )
    parser.add_argument(
        "--capture-only",
        action="store_true",
        help="skip the shipping build and the timing windows; capture the development host (`pill.py run`) instead",
    )
    parser.add_argument(
        "--render-graph",
        action="store_true",
        help="capture render graph detail records in the timing capture and keep it in the run folder",
    )
    parser.add_argument(
        "--setting",
        action="append",
        default=[],
        metavar="NAME=VALUE",
        help="temporarily override a RayTracingSettings field through a hot reload; repeatable",
    )
    parser.add_argument(
        "--sun-angular-radius-degrees",
        type=float,
        default=None,
        help="shortcut for --setting sun_angular_radius_degrees=VALUE",
    )
    parser.add_argument(
        "--slow-pan",
        action="store_true",
        help="hot-reload a slow camera pan before capturing (for the reflection trail check)",
    )
    parser.add_argument(
        "--slow-pan-speed",
        type=float,
        default=0.25,
        help="slow-pan angular speed in radians per second (default: 0.25)",
    )
    parser.add_argument("--skip-build", action="store_true", help="launch the existing shipping binary without building it")


def _record_surface_size(context: runner.BenchmarkContext, process: TimedProcess) -> None:
    """Records the surface size the frames were drawn at, another size being another workload."""
    for line in process.lines():
        size = parse_surface_size(line.text)
        if size:
            context.recorder.parameter("surface", f"{size[0]}x{size[1]}")
            return


# How long the first capture waits for the window to show a picture, and how
# often it looks: a freshly revealed window is blank for a few frames.
FIRST_CAPTURE_ATTEMPTS = 20
FIRST_CAPTURE_DELAY_SECONDS = 0.15


def _capture_first_frame() -> window_capture.Frame:
    """Captures the window once it shows a picture, refusing a blank one."""
    for _attempt in range(FIRST_CAPTURE_ATTEMPTS):
        frame = window_capture.capture_window(WINDOW_TITLE)
        if not window_capture.is_blank(frame):
            return frame
        time.sleep(FIRST_CAPTURE_DELAY_SECONDS)
    raise BenchmarkFailure(
        "every capture is one flat colour: the window is minimised, covered, or the desktop never "
        "presented the shot"
    )


def _record_capture_burst(context: runner.BenchmarkContext, image_path: Path, write_image: bool) -> str:
    """Captures the burst, refuses a blank or frozen picture, and records the image metrics.

    Returns the progress text; raises `BenchmarkFailure` when the picture
    cannot be measured.
    """
    arguments = context.arguments
    frames = [_capture_first_frame()]
    for _index in range(1, arguments.captures):
        time.sleep(arguments.capture_interval)
        frame = window_capture.capture_window(WINDOW_TITLE)
        if window_capture.is_blank(frame):
            raise BenchmarkFailure("a capture in the burst is one flat colour: the window stopped drawing")
        frames.append(frame)
    first = frames[0]
    # The orbiting box moves over the floor, so two captures a moment apart
    # differ in the pixels it crosses; identical ones are a frozen picture.
    if not any(window_capture.frames_differ(first, other) for other in frames[1:]):
        raise BenchmarkFailure(
            "every capture in the burst is identical: the window is frozen (minimised, not redrawing, "
            "or showing a stale frame), so there is nothing to measure"
        )
    if write_image:
        window_capture.write_png(str(image_path), first)
        image_relative = repository_relative(image_path)
        if arguments.render_graph:
            context.recorder.attach(
                "capture",
                {
                    "files": [TIMING_CAPTURE_FILE_NAME],
                    "image": image_relative,
                    "render_graph": True,
                    "profiling_channels": add_render_graph_detail_channel(FRAME_CAPTURE_CHANNELS),
                    "reads": (
                        "One pill-capture version 3 file in this run's folder with render graph structure "
                        "and full detail records, plus the picture PNG of the first captured frame."
                    ),
                },
            )
        else:
            context.recorder.attach("capture", image_relative)

    planes = [window_capture.luma_plane(frame) for frame in frames]
    residual = window_capture.high_pass_plane(first, planes[0])
    width, height = first.width, first.height
    group = "Traced image"
    percent_of_full_luma = 100.0 / 255.0
    for name, region in REGIONS:
        context.recorder.add_sample(
            f"noise.{name}",
            window_capture.region_std(residual, width, height, region) * percent_of_full_luma,
            label=f"{name} noise",
            unit="percent",
            better="lower",
            group=group,
            description="Standard deviation of the high-pass residual (luma - 5x5 box mean) over the region, on the burst's first capture, as a percentage of full luma scale.",
        )
        context.recorder.add_sample(
            f"noise_trimmed.{name}",
            window_capture.region_trimmed_std(residual, width, height, region) * percent_of_full_luma,
            label=f"{name} trimmed noise",
            unit="percent",
            better="lower",
            group=group,
            description="Standard deviation of the high-pass residual over the region after trimming outliers beyond three scaled median absolute deviations, excluding fixed geometry-edge residuals and sparkles; percentage of full luma scale.",
        )
        context.recorder.add_sample(
            f"flicker.{name}",
            window_capture.flicker_from_planes(planes, width, height, region) * percent_of_full_luma,
            label=f"{name} flicker",
            unit="percent",
            better="lower",
            group=group,
            description="Per-pixel standard deviation across the burst's captures, averaged over the region, as a percentage of full luma scale.",
        )
        context.recorder.add_sample(
            f"luma.{name}",
            sum(window_capture.region_mean(plane, width, height, region) for plane in planes)
            / len(planes)
            * percent_of_full_luma,
            label=f"{name} mean luma",
            unit="percent",
            better=None,
            group=group,
            description="The region's mean brightness over the burst, as a percentage of full luma scale.",
        )
    transition_widths = {}
    if not getattr(arguments, "slow_pan", False):
        for name, center, direction, length in PENUMBRA_TRANSECTS:
            transition = window_capture.transition_width_10_90(
                planes[0], width, height, center, direction, length
            )
            if transition is None:
                raise BenchmarkFailure(
                    f"the {name} penumbra transect never crossed the pole shadow edge"
                )
            transition_widths[name] = transition
            context.recorder.add_sample(
                f"penumbra_transition.{name}",
                transition,
                label=f"{name} penumbra transition",
                unit="count",
                better="lower",
                group=group,
                description="Width in pixels between the 10% and 90% luma crossings along the pole-shadow transect.",
            )
        base_width = transition_widths["base"]
        if base_width > 0.0:
            context.recorder.add_sample(
                "penumbra_transition.tip_to_base_ratio",
                transition_widths["tip"] / base_width,
                label="penumbra tip/base transition ratio",
                unit="ratio",
                better=None,
                group=group,
                description="The pole-shadow transition width at the tip divided by its width at the base.",
            )
    return f"{len(frames)} captures of {width}x{height}"


def _record_timing_windows(context: runner.BenchmarkContext, process: TimedProcess, reader: MetricsExportReader) -> None:
    """Records one frame-time window per repetition."""
    arguments = context.arguments
    reader.wait_until_started(context.timeout(30.0))
    warmup_seconds = arguments.warmup_windows * arguments.window_seconds
    if warmup_seconds > 0:
        context.log(f"  [warm-up] {warmup_seconds:.0f} s of frames (not recorded)")
        time.sleep(warmup_seconds)
    reader.read_new()
    for repetition in range(1, context.repetitions + 1):
        time.sleep(arguments.window_seconds)
        if not process.alive():
            raise BenchmarkFailure(f"the host exited during window {repetition}\n--- last output ---\n{process.tail()}")
        summary = _record_frame_window(context.recorder, reader.read_new(), arguments.window_seconds)
        context.progress(repetition, summary)


def _shot_controls_path(project: Path) -> Path:
    """Where the traced example keeps the controls a benchmark may hot-reload."""
    return project / SHOT_CONTROLS_RELATIVE


def _write_shot_controls(
    project: Path,
    overrides,
    slow_pan_speed,
):
    """Writes the patched shot controls and returns `(path, original, changed)`."""
    path = _shot_controls_path(project)
    original = path.read_text(encoding="utf-8")
    try:
        patched = shot_controls.patch_source(original, overrides, slow_pan_speed)
    except ValueError as error:
        raise BenchmarkFailure(str(error)) from error
    if patched != original:
        path.write_text(patched, encoding="utf-8")
        return path, original, True
    return path, original, False


def _restore_shot_controls(path: Path, original: str) -> None:
    """Puts `original` back if the benchmark's patch is still in the file."""
    try:
        if path.read_text(encoding="utf-8") != original:
            path.write_text(original, encoding="utf-8")
    except OSError:
        pass


@contextmanager
def _patched_shot_controls(project: Path, overrides, slow_pan_speed):
    """Temporarily patches the shot controls around a build or capture."""
    if not overrides and slow_pan_speed is None:
        yield
        return
    path, original, changed = _write_shot_controls(project, overrides, slow_pan_speed)
    try:
        yield
    finally:
        if changed:
            _restore_shot_controls(path, original)


def _run_shipping(
    context: runner.BenchmarkContext,
    project: Path,
    overrides,
    slow_pan_speed,
) -> None:
    """Builds the shipping binary, measures its frames and then captures the shot on the development host."""
    arguments = context.arguments
    recorder = context.recorder
    recorder.parameter("posture", "shipping frames, development host picture")
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("window_seconds", arguments.window_seconds)
    recorder.parameter("warmup_windows", arguments.warmup_windows)
    recorder.parameter("profiling_feature", "off")
    recorder.note("The shipping binary links the project and its renderer in: no development host, no reload machinery.")

    scratch_directory = SCRATCH_ROOT / "traced_lighting"
    capture_directory = context.output_directory() if arguments.render_graph else scratch_directory
    export_path = capture_directory / TIMING_CAPTURE_FILE_NAME
    export_path.parent.mkdir(parents=True, exist_ok=True)
    export_path.unlink(missing_ok=True)
    artifacts_directory = scratch_directory / "artifacts"
    artifacts_directory.mkdir(parents=True, exist_ok=True)
    capture_channels = FRAME_CAPTURE_CHANNELS
    if arguments.render_graph:
        capture_channels = add_render_graph_detail_channel(capture_channels)
    environment = shipping_environment(
        {
            PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(export_path),
            PROFILING_CHANNELS_ENVIRONMENT_VARIABLE: capture_channels,
        }
    )

    with _patched_shot_controls(project, overrides, slow_pan_speed):
        with exclusive_host():
            try:
                if arguments.skip_build:
                    binary = shipping_artifact(artifacts_directory, arguments.profile)
                    if binary is None:
                        raise BenchmarkFailure(
                            f"--skip-build: no shipping binary in {repository_relative(artifacts_directory)} "
                            "and no cargo output to fall back on"
                        )
                else:
                    context.step("building the shipping binary")
                    binary = build_shipping_binary(
                        project,
                        ("--features", "rendering"),
                        arguments.profile,
                        artifacts_directory,
                        echo=context.verbose,
                        settings_overrides=WINDOWED_SETTINGS_OVERRIDES,
                    )
                context.step("starting the project")
                with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
                    first_frame = process.wait_for(
                        HEARTBEAT_PATTERN,
                        context.timeout(STARTUP_TIMEOUT_SECONDS),
                        description="the first Heartbeat (frames running)",
                    )
                    context.log(
                        f"  [STEP] frames running after {first_frame.milliseconds / 1000.0:.1f} s; measuring frames"
                    )
                    _record_surface_size(context, process)
                    _record_timing_windows(context, process, MetricsExportReader(export_path))
            finally:
                if not arguments.skip_build:
                    # The bundle is build output: put the committed stub back even
                    # when the run failed, so the tree never keeps a generation.
                    restore_shipping_bundle_stub()

    _capture_development_host(context, project, overrides, slow_pan_speed)


def _capture_development_host(
    context: runner.BenchmarkContext,
    project: Path,
    overrides,
    slow_pan_speed,
) -> None:
    """Runs the development host (`pill.py run`) and records the picture metrics."""
    arguments = context.arguments
    image_path = context.output_directory() / "capture.png"
    needs_hot_reload = bool(overrides) or slow_pan_speed is not None
    environment = dict(os.environ)
    environment.update(MEASURED_LOG_LEVEL)
    environment.update(QUIET_HOST_SWITCHES)
    if needs_hot_reload:
        environment["PILL__HOST__HOT_RELOADING"] = "1"

    control_path = None
    original_controls = None
    controls_changed = False
    try:
        with exclusive_host():
            context.step("starting the development host to capture the shot")
            command = [sys.executable, str(PILL_SCRIPT), "run", str(project)]
            with TimedProcess(command, REPOSITORY_ROOT, environment, echo=context.verbose) as process:
                process.wait_for(
                    TRACED_READY_TOKEN,
                    context.timeout(STARTUP_TIMEOUT_SECONDS),
                    description="the renderer's ray tracing line (the shot is drawing)",
                )
                process.wait_for(
                    FIRST_FRAME_TOKEN,
                    context.timeout(STARTUP_TIMEOUT_SECONDS),
                    description="the first presented frame (the window is shown and capturable)",
                )
                _record_surface_size(context, process)
                if needs_hot_reload:
                    start_index = process.line_count
                    control_path, original_controls, controls_changed = _write_shot_controls(
                        project, overrides, slow_pan_speed
                    )
                    if controls_changed:
                        context.step("waiting for the shot-controls hot reload")
                        process.wait_for(
                            HOT_RELOAD_FINISHED_PATTERN,
                            context.timeout(HOT_RELOAD_TIMEOUT_SECONDS),
                            start_index=start_index,
                            description="the shot-controls hot reload",
                        )
                # Let temporal accumulation settle before the burst, so the noise
                # metric measures the converged picture rather than the first frames.
                time.sleep(CAPTURE_SETTLE_SECONDS)
                context.step(
                    "capturing the shot during the slow pan"
                    if slow_pan_speed is not None
                    else "capturing the shot"
                )
                for repetition in range(1, context.repetitions + 1):
                    text = _record_capture_burst(context, image_path, write_image=repetition == 1)
                    context.progress(repetition, text)
    finally:
        if controls_changed and control_path is not None and original_controls is not None:
            _restore_shot_controls(control_path, original_controls)


def run(context: runner.BenchmarkContext) -> None:
    """Measures the traced-lighting shot: frame time when built as shipping, always the picture."""
    arguments = context.arguments
    project = resolve_project(arguments.project)
    try:
        overrides = shot_controls.parse_setting_overrides(arguments.setting)
        if arguments.sun_angular_radius_degrees is not None:
            overrides.update(
                shot_controls.parse_setting_overrides(
                    [f"sun_angular_radius_degrees={arguments.sun_angular_radius_degrees}"]
                )
            )
    except ValueError as error:
        raise BenchmarkFailure(str(error)) from error
    slow_pan_speed = arguments.slow_pan_speed if arguments.slow_pan else None
    if arguments.render_graph and arguments.capture_only:
        raise BenchmarkFailure("--render-graph needs the timed shipping run; it cannot be combined with --capture-only")
    context.recorder.parameter("project", repository_relative(project))
    context.recorder.parameter("captures", arguments.captures)
    context.recorder.parameter("capture_interval_seconds", arguments.capture_interval)
    context.recorder.parameter("render_graph", arguments.render_graph)
    if overrides:
        context.recorder.parameter(
            "settings_overrides", ", ".join(f"{name}={value}" for name, value in sorted(overrides.items()))
        )
    if slow_pan_speed is not None:
        context.recorder.parameter("slow_pan_speed", slow_pan_speed)
    context.recorder.note(
        "Noise is the standard deviation of luma - 5x5 box mean over a region on the burst's first capture; "
        "noise_trimmed trims outliers beyond three scaled median absolute deviations, excluding fixed "
        "geometry-edge residuals and sparkles; flicker is the per-pixel standard deviation across the "
        "burst, averaged over the region; all three are percentages of full luma scale; "
        "penumbra_transition.* measures the 10-90% luma transition across the pole shadow base and tip."
    )
    if arguments.capture_only:
        context.recorder.parameter("posture", "development host")
        context.recorder.parameter("profiling_feature", "off")
        context.recorder.note(
            "--capture-only: the development host runs the project and only the picture metrics are recorded."
        )
        _capture_development_host(context, project, overrides, slow_pan_speed)
    else:
        _run_shipping(context, project, overrides, slow_pan_speed)


DEFINITION = runner.BenchmarkDefinition(
    name="traced_lighting",
    title="Traced lighting",
    description="The traced-lighting shot in its window: frame time and GPU passes, plus the noise and flicker of the traced picture.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/traced_lighting.py",
        "python devops/benchmarks/scenarios/traced_lighting.py --capture-only --label \"after temporal\"",
        "python devops/benchmarks/scenarios/traced_lighting.py --capture-only --setting sun_angular_radius_degrees=0",
        "python devops/benchmarks/scenarios/traced_lighting.py --capture-only --slow-pan --label \"reflection pan\"",
        "python devops/benchmarks/pill-mark.py run traced_lighting --compare-to previous",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
