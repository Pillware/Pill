#!/usr/bin/env python3
"""
Pill Lab benchmark: the pills demo in a window - every frame drawn, every pass timed.

REQUIREMENTS
  - Python 3.8+
  - The Rust toolchain on PATH (the host is built before it is measured)
  - A desktop session and a GPU: the benchmark opens the demo's window

DESCRIPTION
    The windowed twin of `pills_iteration`: the same 100,000 pills, with the
    renderer drawing every one. The host is built with `rendering,metrics`
    and started with an uncapped present mode (`PILL_PRESENT_MODE=immediate`),
    so a frame is the update plus the draw and nothing waits for vsync.

    From the engine's metrics export, every window of frames records the mean,
    p50, p95, p99 and worst frame time, the engine pass against the rest of
    the frame (the renderer draws from a system, so its CPU side is inside
    the engine pass) and the world's counts. With `PILL_GPU_PROFILE=1` set, the renderer also times each GPU
    pass and prints a report every 120 frames; every report that arrives while
    frames are recorded is one sample of each pass, plus their sum, laid out
    as the GPU passes breakdown. The surface size the frames were drawn at is
    stored with the run, because another size is another workload.

    Its runs are stored apart from the headless `pills_iteration`, so a
    comparison never sets a drawn frame against an undrawn one. Every option
    of `pills_iteration` except `--windowed` applies here.

USAGE
    python devops/benchmarks/bench_pills_windowed.py [shared options]
        [--project DIR] [--profile dev|development-optimized]
        [--window-seconds S] [--warmup-windows N] [--no-metrics]
        [--keep-watchers] [--skip-build]

EXAMPLE USAGE
    python devops/benchmarks/bench_pills_windowed.py
    python devops/benchmarks/bench_pills_windowed.py --profile development-optimized --repetitions 15
    python devops/benchmarks/pill_lab.py run pills_windowed --compare-to previous

--- SCRIPT ---
"""

# Standard library
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402

# The headless benchmark holds the measurement; this one always draws.
from bench_pills_iteration import add_shared_arguments, run_pills  # noqa: E402


def run(context: runner.BenchmarkContext) -> None:
    """Runs the pills demo in its window and records frames and GPU passes."""
    run_pills(context, windowed=True, scratch_name="pills_windowed")


DEFINITION = runner.BenchmarkDefinition(
    name="pills_windowed",
    title="Pills windowed",
    description="The pills demo in a window: every frame's time with the renderer drawing 100,000 pills, and each GPU pass.",
    run=run,
    add_arguments=add_shared_arguments,
    default_repetitions=10,
    example_usage=(
        "python devops/benchmarks/bench_pills_windowed.py",
        "python devops/benchmarks/bench_pills_windowed.py --profile development-optimized --repetitions 15",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
