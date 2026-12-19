#!/usr/bin/env python3
"""
PillMark benchmark: the pills demo in a window - every frame drawn, every pass timed.

REQUIREMENTS
  - Python 3.11+
  - The Rust toolchain on PATH (the host is built before it is measured)
  - A desktop session and a GPU: the benchmark opens the demo's window

DESCRIPTION
    The windowed twin of `pills_iteration`: the same 100,000 pills, with the
    renderer drawing every one. The shipping binary is built with `rendering`
    in a release profile - the project and its renderer linked in, no
    development host - with an uncapped present mode baked in
    (`PILL__ENGINE__PRESENT_MODE=immediate` given to the build), so a frame is
    the update plus the draw and nothing waits for vsync. The capture export
    needs no profiling feature; a scope-tree run adds `profiling`, and every run
    records that build as its `profiling_feature` parameter.

    From the engine's capture export, every window of frames records the loop's
    period (one frame's start to the next: the rate the demo runs at), the
    engine frame and the engine pass inside it, the draw and the present the
    windowed driver times after the frame, the percentiles and the worst of
    both the period and the engine frame, and the world's counts. The capture
    names `gpu_pass_times` in `PILL_PROFILING_CHANNELS` (in
    `FRAME_CAPTURE_CHANNELS`), so the renderer records every GPU pass's time as
    a per-frame series beside the frame time: every recorded window is one
    sample of each pass, plus their sum, laid out as the GPU passes breakdown.
    The surface size the frames were drawn at is stored with the run, because
    another size is another workload. `--render-graph` adds the render graph
    detail channel and keeps the capture in the run folder so the stored run
    opens on the live page with its graph versions.

    Its runs are stored apart from the headless `pills_iteration`, so a
    comparison never sets a drawn frame against an undrawn one. Every option
    of `pills_iteration` except `--windowed` applies here.

    `--static` holds every pill still (`PILL_BENCH_STATIC=1` at run time), so
    a frame draws an unchanging scene; label such runs apart from moving ones.

USAGE
    python devops/benchmarks/scenarios/pills_windowed.py [shared options]
        [--project DIR] [--render-graph] [--profile release|release-fast]
        [--window-seconds S] [--warmup-windows N] [--skip-build]
        [--static]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/pills_windowed.py
    python devops/benchmarks/scenarios/pills_windowed.py --profile release-fast --repetitions 15
    python devops/benchmarks/scenarios/pills_windowed.py --render-graph
    python devops/benchmarks/pill-mark.py run pills_windowed --compare-to previous

--- SCRIPT ---
"""

# Standard library
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner  # noqa: E402

# The headless benchmark holds the measurement; this one always draws.
from pills_iteration import add_shared_arguments, run_pills  # noqa: E402


def add_arguments(parser) -> None:
    add_shared_arguments(parser)
    parser.add_argument("--static", action="store_true", help="hold every pill still (PILL_BENCH_STATIC=1)")


def run(context: runner.BenchmarkContext) -> None:
    """Runs the pills demo in its window and records frames and GPU passes."""
    os.environ["PILL_BENCH_STATIC"] = "1" if context.arguments.static else "0"
    context.recorder.parameter("static", context.arguments.static)
    run_pills(context, windowed=True, scratch_name="pills_windowed")


DEFINITION = runner.BenchmarkDefinition(
    name="pills_windowed",
    title="Pills windowed",
    description="The pills demo in a window: every frame's time with the renderer drawing 100,000 pills, and each GPU pass.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=10,
    example_usage=(
        "python devops/benchmarks/scenarios/pills_windowed.py",
        "python devops/benchmarks/scenarios/pills_windowed.py --profile development-optimized --repetitions 15",
        "python devops/benchmarks/pill-mark.py run pills_windowed --label static --static",
        "python devops/benchmarks/scenarios/pills_windowed.py --render-graph",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
