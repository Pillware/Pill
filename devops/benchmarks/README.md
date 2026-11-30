# Pill Lab: benchmarks

Python scripts that measure Pill's development loop. Each run is stored as one
JSON file, and a zero-build web viewer browses and compares the stored runs.

```
devops/benchmarks/
├── pill_lab.py               the CLI: run, list, show, compare, serve, self-test
├── bench_host_startup.py     one file per benchmark, found by its name
├── bench_editor_startup.py
├── bench_hot_reload.py
├── bench_development_incremental_build.py
├── bench_development_clean_build_and_launch.py
├── bench_shipping_release_build.py
├── bench_pills_iteration.py
├── benchmark_framework/      what every benchmark shares
├── viewer/                   the web viewer: HTML, CSS, two JS modules, no build
└── measurements/             the stored runs (gitignored, machine-specific; --measurements-dir moves it)
```

Everything is standard-library Python 3.8+, and the viewer has no build step.
It loads only two things from the network: the Inter font and the favicon
(`pillengine.org`). Offline it works the same, with the system font and no tab
icon. The benchmarks that build the engine need the Rust toolchain.

## Quick start

```powershell
python devops/benchmarks/pill_lab.py benchmarks                 # what can be measured
python devops/benchmarks/pill_lab.py run host_startup           # measure and store
python devops/benchmarks/pill_lab.py serve --open               # browse: http://127.0.0.1:5180/
```

Each benchmark also runs on its own, with the same flags:

```powershell
python devops/benchmarks/bench_host_startup.py --repetitions 10
```

## Before and after a change

```powershell
python devops/benchmarks/pill_lab.py run editor_startup --label before
# ... change the code ...
python devops/benchmarks/pill_lab.py run editor_startup --label after --compare-to previous
python devops/benchmarks/pill_lab.py compare editor_startup --format markdown   # for a PR
```

`compare` picks runs with `--current` and `--baseline`. Both default to the
newest run and the one before it. A run is named by `latest`, `previous`, an
index (0 is the newest), or any unique part of a run id or label. With
`--fail-on-regression`, `compare` exits 2 when a metric regressed
significantly (1 means the command itself failed), so a script can gate on it.
Every data command takes `--json`.

The viewer does the same from the page, in the layout of the earlier Pill Lab
dashboard:

- The sidebar holds the benchmarks with their run counts, the run state, and a
  filterable list of every metric with a sparkline and a verdict dot.
- The main column holds, in order:
  - the **Measurement / Compare against** pickers;
  - both runs' environment panels (rows that differ are red, and the link icon
    breaks when the setups differ);
  - the run panel: type arguments and press **Run**, and the output streams
    into its terminal;
  - headline tiles, a regression banner, the headline bar chart, one card per
    breakdown with its phase bar, the history of every stored run, and a table
    of all metrics;
  - one collapsible card per metric, with Samples, Distribution and History
    charts and its statistics.

When a run passes, the page shows the new run against the one you were looking
at.

The viewer reloads itself while you work on it. The page polls
`/api/viewer-version` once a second. A saved `styles.css` is swapped in
place, keeping expanded rows and the scroll position, and any other file
under `viewer/` reloads the page, keeping the selection and the scroll
position. Python changes under `benchmark_framework/` still need a server
restart. New measurement files appear on the next refresh, because every
listing reads the store from disk.

## The benchmarks

| Name | What it measures | Default |
| --- | --- | --- |
| `host_startup` | `pill_standalone` from spawn to `Entering project loop`, phase by phase: first output, engine start, the startup cargo batch, module loads. Each module's span splits into build step + staging + DLL load, registration, and watchers + patch arming. The host's own analytics table is recorded beside it. `--windowed` times the first frame too. | 5 launches + 1 warm-up, `devops/tests/projects/native` |
| `editor_startup` | `pill_editor` from spawn to its first presented frame: the same phases plus splash, renderer module, GPU and surface, splash hidden, and window created. It then quits through the scripted channel and times quit to exit. Runs in a sandboxed `LOCALAPPDATA` under `local/pill_lab/`. | 5 launches + 1 warm-up, `devops/tests/projects/native` |
| `hot_reload` | Real reversible edits (the reload suites' edit points), timed from the file write: a project reload, a module reload, and the module's cascade into the project. Each records the watcher's latency, the host's build/stage/load/init/migrate, what is left over (`rest`), and the crates cargo rebuilt. Every edited file is restored. | 5 edits per case + 1 warm-up |
| `development_incremental_build` | A no-op `cargo build`, then the same build after touching `pill_engine_core/src/lib.rs` (`--touch name=path` for others, `--check` for `cargo check`). Every rebuilt unit's compile time comes from cargo's `--timings` report. | 3 rounds |
| `development_clean_build_and_launch` | From no build at all to a running editor: `pill_editor` built cold, then its first launch on a cold module build tree, to the first frame. Records the whole wait, the editor's build and every build the host starts during the launch (the startup batch compiling every module and the project, then the renderer module), each with its wall time, its summed unit time split into modules, engine crates and external crates, one metric per module and engine unit, the slowest external crates and the critical path (attached). Also the launch's phases, each module's span, the shader cook and the host's analytics. `--frontend standalone` (`--windowed`) measures the development host instead. | 3 repetitions, `devops/tests/projects/native` |
| `shipping_release_build` | `build_shipping.py` for a project, `cold` (empty shipping cache) and `warm` (again, nothing changed): bundle generation, the `dotnet` build of a C# project, the cargo release build, copying the artifacts, the license notices and the report, from the script's own lines. The cargo build is broken down like `development_clean_build_and_launch`'s (the asset pack is `pill_shipping_bundle (build script run)`, the fat-LTO link `pill_standalone (bin)`), and the shipped executable's size is recorded. `--state`, `--windowed`, `--profile`, `--csharp-aot`. | 3 repetitions of cold + warm, `devops/tests/projects/native` |
| `pills_iteration` | `examples/pills/pills_rust`, 100,000 entities. Every frame's time comes from the engine's metrics export (see below), and each `--window-seconds` window records the mean, p50, p95, p99 and worst frame. It also records the engine pass against the rest of the frame, and the world's entity, archetype, system and component counts. Headless by default, which is pure update throughput since that loop is unpaced. `--windowed` adds the renderer, uncapped. Hot reload watchers are off. `--no-metrics` falls back to the Heartbeat line's window averages, with no `metrics` build. | 10 windows of 3 s after 2 warm-up windows |
| `pills_windowed` | The same pills demo in its window, with the renderer drawing every pill (built `rendering,metrics`, present mode uncapped). It records the same per-frame metrics, plus each GPU pass's time from the renderer's profiler (`PILL_GPU_PROFILE=1`, one report every 120 frames) as a "GPU passes" breakdown, and the surface size. Its history is kept apart from the headless runs, so a comparison never sets a drawn frame against an undrawn one. It opens a window on the desktop while it runs. | 10 windows of 3 s after 2 warm-up windows |

Shared flags on every benchmark: `--repetitions N`, `--label TEXT`,
`--note TEXT`, `--compare-to SELECTOR`, `--no-save`, `--json`, `--verbose`
(echo the driven process's output), `--timeout-scale F`,
`--measurements-dir DIR` (the store, see [The measurement file](#the-measurement-file)). The host-driving
benchmarks also take `--profile dev|development-optimized`, `--project DIR` and
`--skip-build`. `pill_lab.py run <name> --help` lists everything.

Measure performance work with `--profile development-optimized`. The `dev`
profile is unoptimized, so a frame time measured there mostly reflects debug
code.

### Things to know

- **One host at a time.** Every host-driving benchmark takes the same
  machine-wide host lock as the `devops/tests/` suites, and clears stray
  `pill_standalone` and `pill_editor` processes. A benchmark started while a
  suite runs waits for it.
- **Builds re-split the shared DLLs.** Building `pill_standalone` after
  `pill_editor` leaves the editor loading mismatched `pill_core.dll` copies.
  `editor_startup` therefore builds the editor right before it launches it, and
  `development_incremental_build` warns that it leaves the editor stale.
- **Warm runs.** The startup benchmarks throw away one launch first, so the
  startup cargo batch is a no-op in every measured launch. `--no-warmup`
  measures the first launch too.
- **Cold runs keep your build.** `development_clean_build_and_launch` and a
  cold `shipping_release_build` need the build directories gone, so they
  rename them to
  `<name>.pill_lab_set_aside` (`modules/target/debug` and `modules/target/hot`;
  the project's `build/build_meta/pill_build_data`), build from nothing,
  delete what they built and rename the originals back. A run that was killed
  leaves the `.pill_lab_set_aside` folders behind, and the next run puts them
  back before it starts. Both need the disk space of one more build.
- **Shipping leaves the tree as it was.** Generating the shipping bundle
  rewrites `build/pill_shipping_bundle/` and `modules/Cargo.lock`;
  `shipping_release_build` gives both their bytes from before the run back, and
  deletes the dated artifact folders it created (`--keep-artifacts` keeps
  them). It takes the host lock, but leaves running editors alone.
- **Build reports.** Both build benchmarks copy every cargo timings report
  they read beside the run's measurement, to
  `<store>/<benchmark>/<run id>/repetition_<n>/` (under `local/pill_lab/`
  with `--no-save`). The run's `attachments` name each copy, with every unit
  and the critical path of each build.

### The engine's metrics export

Log lines give a benchmark a few numbers per run. The engine's `metrics`
recorder (`modules/engine/pill_core/src/metrics.rs`) sees every value: the
frontend's frame time (`engine.frame_time_ms`), the engine pass
(`ecs.frame_time_ms`), and the world gauges (`ecs.entities`,
`ecs.storage.archetypes`, `ecs.systems`, `ecs.components`).

Build a host with the `metrics` cargo feature
(`cargo build -p pill_standalone --features metrics`) and start it with
`PILL_METRICS_EXPORT=<file>`. Every quarter second, the recorder appends what
was recorded since its last write to that file as JSON lines:

```
{"format":"pill-metrics","version":1,"pid":4242,"flush_interval_ms":250}
{"t":1.25,"metric":"engine.frame_time_ms","kind":"histogram","values":[16.61,16.7]}
{"t":1.25,"metric":"ecs.entities","kind":"gauge","value":200001}
```

`benchmark_framework/metrics_export.py` reads the file incrementally. Each
`read_new()` returns exactly what was recorded since the previous call: call
it once to discard a warm-up, then once per window. A `metrics::histogram!`,
`gauge!` or `counter!` added anywhere in the engine shows up in the export with
nothing else to change.

`metrics` is a build posture like `rendering`. The host passes it on to the
modules and the project it builds, so the first run in that posture rebuilds
the engine. Builds without the feature compile none of this.

## The measurement file

One JSON file per run, never overwritten:
`measurements/<benchmark>/<benchmark>_<YYYY-MM-DD_HH-MM-SS>.json`. A run that
keeps files of its own (the build benchmarks' cargo reports) puts them in a
folder named after the run beside it.

`--measurements-dir DIR` keeps the store somewhere else, for example a
scratch directory for trial runs or a shared drive. Every benchmark and the
`run`, `list`, `show`, `compare` and `serve` commands take it; a relative path
is taken from the current directory. Pass the same folder to the commands
that read the runs back, and to `serve`, whose page then starts its runs into
that store too:

```powershell
python devops/benchmarks/pill_lab.py run development_clean_build_and_launch --label before --measurements-dir D:/bench_results
python devops/benchmarks/pill_lab.py compare development_clean_build_and_launch --measurements-dir D:/bench_results
python devops/benchmarks/pill_lab.py serve --open --measurements-dir D:/bench_results
```

Every benchmark writes the same shape:

```jsonc
{
  "format": "pill-lab-measurement", "schema_version": 1,
  "benchmark": "host_startup", "title": "Host startup", "description": "...",
  "run_id": "host_startup_2026-11-29_00-22-07",
  "timestamp": "2026-11-29T00:22:07+01:00", "label": "after",
  "parameters": { "repetitions": 5, "project": "devops/tests/projects/native", ... },
  "git": { "commit": "...", "branch": "...", "dirty": true, "dirty_paths": [...] },
  "environment": { "cpu": "...", "ram_gb": 31.8, "power_plan": "Balanced", "rustc": "...", ... },
  "command": { "argv": [...], "duration_seconds": 37.7 },
  "notes": ["..."],
  "metrics": [
    {
      "id": "module.pill_rendering.total", "label": "pill_rendering",
      "group": "Module loads", "unit": "ms", "better": "lower",
      "description": "...",
      "samples": [279.6, 281.0, ...],          // one per repetition, always kept
      "summary": { "median": ..., "confidence_low": ..., "confidence_high": ..., ... }
    }
  ],
  "breakdowns": [
    { "id": "module_loads", "label": "Module loads", "unit": "ms",
      "metric_ids": ["module.pill_rendering.total", ...], "total_metric_id": null }
  ],
  "attachments": { }                          // free-form extra data
}
```

`unit` is one of `ns us ms s fps count percent bytes ratio`. `better` is
`lower`, `higher`, or `null` for a value that is reported but never judged (an
entity count, a crate count). A breakdown lists metrics that happen one after
another, and the viewer lays their medians end to end. Because every
benchmark shares this shape, the CLI and the viewer contain no code for any
particular benchmark.

## How runs are compared

A comparison is computed in one place, `benchmark_framework/comparison.py`.
The CLI prints it and the viewer asks the server for it, so the two never
disagree. For each metric:

1. The centre is the **median**. Its uncertainty is a bootstrap 95% interval,
   with a fixed seed so the same two files always give the same answer.
2. A change smaller than **3%** of the baseline median is *unchanged*.
3. With fewer than **5 samples** on either side the change is reported as
   *too few samples*: never trust a verdict from a smoke run.
4. Otherwise a two-sided **Mann-Whitney U** test decides. It is exact for small
   tie-free samples and uses the normal approximation otherwise. When p ≥ 0.05
   the change is *within noise*; when p < 0.05 it is *improved* or *regressed*,
   depending on the metric's direction.

Both the threshold and the test are needed. Two back-to-back runs of identical
code routinely differ by more than 3%, and a long enough run makes a 0.3%
change "significant". The comparison also lists the parameters and
environment fields that differ between the two runs (another profile, power
plan or toolchain), because those explain more regressions than code does.

`pill_lab.py self-test` checks the statistics, the verdicts and the log parsers
against known answers in about a second. Run it after changing
`benchmark_framework/`.

## Adding a benchmark

Create `devops/benchmarks/bench_<name>.py`. The CLI and the viewer find it by
its file name:

```python
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from benchmark_framework import runner


def add_arguments(parser):
    parser.add_argument("--size", type=int, default=1000)


def run(context):
    recorder = context.recorder
    recorder.parameter("size", context.arguments.size)
    for repetition in range(1, context.repetitions + 1):
        milliseconds = ...  # measure one sample
        recorder.add_sample("thing", milliseconds, label="the thing", unit="ms", better="lower", group="Totals")
        context.progress(repetition, f"{milliseconds:.1f} ms")


DEFINITION = runner.BenchmarkDefinition(
    name="<name>",                     # must match the file name
    title="The thing",
    description="What one sample is, in one sentence.",
    run=run,
    add_arguments=add_arguments,
)

if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
```

The framework already provides:

- `processes.TimedProcess`: launch a process and get every output line with its
  arrival time.
- `host_runs`: the host lock, `build_package` and `host_environment`.
- `host_logs`: parsers for the Heartbeat, `Hot reload finished`, the startup
  analytics table and cargo's rebuilt-crate lines.
- `startup_timeline`: milestones, module spans and the host's analytics.
- `cargo_timings`: reading a `cargo build --timings` report, sorting its
  crates into modules, engine crates and external crates, and recording a
  build from it.
- `build_caches`: setting build directories aside for a cold build and
  putting them back.

Raise `processes.BenchmarkFailure` when a measurement cannot be taken. The run
then stores nothing, so a partial run never shows up as a regression.
