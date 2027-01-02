# PillMark: benchmarks

Python scripts that measure Pill's development loop. Each run is stored as one
JSON file, and a zero-build web viewer browses and compares the stored runs.

```
devops/benchmarks/
├── pill-mark.py              the CLI: run, list, show, compare, import, serve, self-test
├── scenarios/                one `<name>.py` per benchmark, found by its name
├── pill-mark/
│   ├── core/                 what every benchmark shares (PillMark's own `core`)
│   └── viewer/               the web viewer: HTML, CSS, native ES modules, no build
└── measurements/             the stored runs (gitignored, machine-specific; --measurements-dir moves it)
```

Everything is standard-library Python 3.11+ (the framework reads Cargo manifests
through `devops.core.workspace_graph`), and the viewer has no build step
and loads no external assets: it uses the local `pill-mark.svg` icon and the
system sans-serif stack. The benchmarks that build the engine need the Rust
toolchain.

## Quick start

```powershell
python devops/benchmarks/pill-mark.py benchmarks                 # what can be measured
python devops/benchmarks/pill-mark.py run host_startup           # measure and store
python devops/benchmarks/pill-mark.py serve --open               # browse: http://127.0.0.1:5180/
```

Each benchmark also runs on its own, with the same flags:

```powershell
python devops/benchmarks/scenarios/host_startup.py --repetitions 10
```

## Before and after a change

```powershell
python devops/benchmarks/pill-mark.py run editor_startup --label before
# ... change the code ...
python devops/benchmarks/pill-mark.py run editor_startup --label after --compare-to previous
python devops/benchmarks/pill-mark.py compare editor_startup --format markdown   # for a PR
```

`compare` picks runs with `--current` and `--baseline`. Both default to the
newest run and the one before it. A run is named by `latest`, `previous`, an
index (0 is the newest), or any unique part of a run id or label. With
`--fail-on-regression`, `compare` exits 2 when a metric regressed
significantly (1 means the command itself failed), so a script can gate on it.
Every data command takes `--json`.

The viewer does the same from the page, in the layout of the earlier PillMark
dashboard:

- The sidebar holds the benchmarks with their run counts (benchmarks with
  stored runs first, empty ones grouped below), and a filterable list of every
  metric with a sparkline and a verdict dot.
- The main column holds, in order:
  - the **Measurement / Compare against** pickers;
  - both runs' environment panels (rows that differ are red, and the link icon
    breaks when the setups differ);
  - the run panel: its visible option controls come from the benchmark's
    argparse options, extra arguments remain available in the text field, and
    pressing **Run** streams the output into the terminal; a restarted page
    restores the latest job's state and output;
  - headline tiles, the log-token verdict (below), a regression banner, the
    headline bar chart, one card per breakdown with its phase bar, the history
    of every stored run, and a table of all metrics;
  - one collapsible card per metric, with Samples, Distribution and History
    charts and its statistics.

The all-metrics table has a **Tree / List** switch above it, the same choice
`show` prints: Tree nests each total's phases under it (and a phase's own
breakdown under the phase) in the order the run produced them; List is the flat
one-row-per-metric table. In Tree mode a row that has phases under it carries a
chevron, and clicking the chevron or the space around it in the row's left strip
folds those phases away or opens them again - the fold shrinks each cell's
content and padding to nothing, the group's rows following one another a few
milliseconds apart so the block closes as one movement rather than every nested
parent collapsing on its own; the unfold grows the revealed rows back over
200 ms, one row every 12 ms. Both are skipped when the browser reports
`prefers-reduced-motion`. A row's **name is the only thing that links to its
card** - it is a button, tinted brand red under the pointer, in both modes -
while the background beside it only folds (and a row with nothing under it does
not answer a click on its background at all). The table's columns are given
fixed widths, so a row coming or going never slides the numbers sideways (a
narrow window scrolls the table instead of squeezing it). Roots keep their
numbers while a group is folded, so a folded tree still lines up. Under the
table, Collapse all rows closes the **top-level groups only**, leaving whatever
was opened inside them as it was - reopening one brings its contents back the
way the reader left them - and Expand all rows opens everything; a count beside
it says how many rows a fold is hiding. The
choice is remembered in the browser. A run recorded before breakdowns carried
their parents prints its loose sections at the end of the tree; a new run of
that benchmark nests them.

When a run passes, the page shows the new run against the one you were looking
at.

The viewer reloads itself while you work on it. The page polls
`/api/viewer-version` once a second. A saved `styles.css` is swapped in
place, keeping expanded rows and the scroll position, and any other file
under `pill-mark/viewer/` reloads the page, keeping the selection and the scroll
position. Python changes under `pill-mark/core/` still need a server
restart. New measurement files appear on the next refresh, because every
listing reads the store from disk.

## The benchmarks

| Name | What it measures | Default |
| --- | --- | --- |
| `host_startup` | `pill_standalone` from spawn to `Entering project loop`, phase by phase: first output, engine start, the startup cargo batch, module loads. Each module's timing splits into build step + staging + DLL load, registration, and watchers + patch arming. The phases, module timings and host analytics come from the launch's capture export (`host.startup.phase_ms`, `host.module.*_ms`, `host.memory.rss_mb`); a launch without a capture fails. `--windowed` times the first frame too. | 5 launches + 1 warm-up, `devops/benchmarks/projects/minimal_scene/minimal_scene_rust` |
| `editor_startup` | `pill_editor` from spawn to its first presented frame: the same phases plus splash, renderer module, GPU and surface, splash hidden, and window created. It then quits through the scripted channel and times quit to exit. Runs in a sandboxed `LOCALAPPDATA` under `local/pill-mark/`. | 5 launches + 1 warm-up, `devops/benchmarks/projects/minimal_scene/minimal_scene_rust` |
| `editor_scene_startup` | The cached counterpart of `editor_startup`, aimed at one surface: it launches the existing `pill_editor` (nothing is built; `--build` rebuilds first) and records `spawn to scene viewport first frame`, from the spawn to the frame the renderer presents on the first scene view's surface (found through `[editor] scene surface attached surface=<id>` and that surface's `first frame presented` line). The startup is 15 consecutive phases: the executable's start, the editor's window and posture, the engine's start, the splash appearing, the one cargo batch, the modules, the renderer module, the GPU adapter, the surface, the splash hiding, the game surface, the scene surface, the window, the shell's first UI session, and the scene's first frame. Beside them it records the per-module timings, those timings summed by phase (build/stage/load, registration, watchers), the host's analytics, and the shutdown split into the quit being noticed, the modules unloading and the exit. A warm-up launch makes the host's startup cargo batch a no-op, so the measured launches are a returning user's start. Runs in a sandboxed `LOCALAPPDATA` under `local/pill-mark/`. | 5 launches + 1 warm-up, `devops/benchmarks/projects/minimal_scene/minimal_scene_rust` |
| `hot_reload` | Real reversible edits on the minimal scene project, timed from the file write: a project reload (the cube's spin rate), a module reload (`pill_spline`, which the project loads and depends on), and the module's cascade into the project. Each records the watcher's latency, the host's build/stage/load/init/migrate, what is left over (`rest`), and the crates cargo rebuilt. Every edited file is restored. | 5 edits per case + 1 warm-up, `devops/benchmarks/projects/minimal_scene/minimal_scene_rust` |
| `development_incremental_build` | A no-op `cargo build`, then the same build after touching `pill_engine_core/src/lib.rs` (`--touch name=path` for others, `--check` for `cargo check`). Every rebuilt unit's compile time comes from cargo's `--timings` report. | 3 rounds |
| `development_clean_build_and_launch` | From no build at all to a running editor: `pill_editor` built cold, then its first launch on a cold module build tree, to the first frame. Records the whole wait, the editor's build and every build the host starts during the launch (the startup batch compiling every module and the project, then the renderer module), each with its wall time, its summed unit time split into modules, engine crates and external crates, one metric per module and engine unit, the slowest external crates and the critical path (attached). Also the launch's phases, each module's timing, the shader cook and the host's analytics. `--frontend standalone` (`--windowed`) measures the development host instead. | 3 repetitions, `devops/benchmarks/projects/minimal_scene/minimal_scene_rust` |
| `shipping_release_build` | `pill.py build` for a project, `cold` (empty shipping cache) and `warm` (again, nothing changed): bundle generation, the `dotnet` build of a C# project, the cargo release build, copying the artifacts, the license notices and the report, from the script's own lines. The cargo build is broken down like `development_clean_build_and_launch`'s (the asset pack is `pill_shipping_bundle (build script run)`, the fat-LTO link `pill_standalone (bin)`), and the shipped executable's size is recorded. `--state`, `--windowed`, `--profile`, `--csharp-aot`. | 3 repetitions of cold + warm, `devops/benchmarks/projects/minimal_scene/minimal_scene_rust` |
| `pills_iteration` | `devops/benchmarks/projects/ecs_performance/ecs_performance_rust`, 100,000 entities, in the **shipping** posture: the project is linked into `pill_standalone` by `pill.py build` and built in a release profile, so no development host and no reload machinery is in the run. Every frame's time comes from the engine's capture export (see below), and each `--window-seconds` window records the loop's period (start to start, draw and present included - the rate the demo runs at), the engine frame up to the end of the systems, the engine pass inside it, and the percentiles and worst of both, plus the world's entity, archetype, system and component counts. Headless by default, which is pure update throughput since that loop is unpaced, so the period and the engine frame are the same number. `--windowed` adds the renderer, uncapped, and the draw and present the frame ends before. Capture export needs no profiling feature; a scope-tree run builds with `profiling` and records the frame's scope tree (see "The scope tree" above), `--no-scopes` leaves the recorder off for an overhead A/B, and every run records the build as its `profiling_feature` parameter. `--windowed` GPU pass times come from `renderer.gpu_pass_ms` in the capture, which names `gpu_pass_times` in `PILL_PROFILING_CHANNELS` (`FRAME_CAPTURE_CHANNELS`). `--render-graph` (with `--windowed` on `pills_iteration`) adds `gpu_render_graph_detail` to the channels, keeps the capture under the run folder, and attaches it as `attachments.capture.files` so the stored run opens on the live page with graph versions. | 10 windows of 3 s after 2 warm-up windows |
| `pills_windowed` | The same pills demo in its window and the same shipping posture, built `rendering` (and `profiling` for a scope-tree run) with the project's renderer linked in, present mode uncapped. It records the same per-frame metrics - the loop's period is the rate the window shows, and the draw and present is the rest of it the engine frame leaves out - plus each GPU pass's time from the renderer's profiler on the capture's `gpu_pass_times` channel (named in `PILL_PROFILING_CHANNELS`, one sample per window) as a "GPU passes" breakdown, and the surface size. Its history is kept apart from the headless runs, so a comparison never sets a drawn frame against an undrawn one. It opens a window on the desktop while it runs. `--render-graph` adds the render graph detail channel and keeps the capture in the run folder, attached for the live page. | 10 windows of 3 s after 2 warm-up windows |
| `traced_lighting` | `examples/rendering/traced_lighting_rust` (not in Git, so a fresh clone needs `--project`) in its window and the `pills_windowed` shipping posture, built `rendering` (no profiling feature; the run records `profiling_feature=off`) with present mode uncapped and its capture naming `gpu_pass_times` in `PILL_PROFILING_CHANNELS`: the same frame-period and engine-frame metrics per `--window-seconds` window. Per repetition it then reads the window back with `PrintWindow` (`pill-mark/core/window_capture.py`, Windows-only, no third-party imaging) for `--captures` frames and records, per named region of the fixed shot - penumbra, crease, open floor, metal row, static floor - the noise (standard deviation of `luma - 5x5 box mean`, in percent of full luma scale), the flicker (per-pixel standard deviation across the burst) and the mean luma, plus one PNG of the first capture beside the run's JSON. A blank or unchanging capture is refused. `--capture-only` skips the build and the timing windows and captures the development host (`pill.py run`), which is the inner loop of a renderer change. `--render-graph` adds the render graph detail channel to the timing capture, keeps it in the run folder, and attaches it beside the picture in `attachments.capture` as `files` and `image`. | 5 windows of 3 s after 2 warm-up windows, 8 captures per window |
| `flythrough` | The `open_world` project (not in Git, so a fresh clone needs `--project`, for example `devops/benchmarks/projects/bistro/bistro_rust`), whose camera rides a spline across the world at a fixed rate, recorded as a **capture**. The capture is the engine's pill-capture version 3 file - the frame time and the project's `open_world.rail.progress`, one sample per frame, so a reader pairs "this frame" with "this piece of world" - with the scopes channel in the same file when `--scopes` is on (`attachments.capture` names the capture files). Each launch is one ride, recorded after a warm-up ride. The ride's frames give the mean, p50, p95, p99 and worst frame, the frame count, the ride time, the frame rate and the number of frames of 1 ms or more. Capture export needs no profiling feature; `--scopes` builds the host with `profiling` and records `profiling_feature=on`. Uncapped present mode, hot reload watchers off; `--ride-seconds` sets the pass length, `--headless` drops the renderer, `--render-graph` adds the render graph detail channel to a windowed ride and its capture attachment, `--isolated-host` builds and launches a private copy of the engine workspace and host (first run cold) without taking the host lock. | 5 rides + 1 warm-up, 30 s each, `devops/benchmarks/projects/open_world/open_world_rust` |

### The benchmark projects

The benchmarks run on their own projects under `projects/`, never on an example
or a test project, so a change made for a demo or a suite never moves a stored
measurement. `devops/core/projects.py` names them (`BENCHMARK_PROJECTS` and the
`MINIMAL_SCENE_*`, `ECS_PERFORMANCE_*` and `OPEN_WORLD_*` roles), and a
benchmark imports its default from there instead of spelling a path. A group
holds a Rust project and, where the scene has a managed twin, a C# project
running the same one; each project is named after its own directory, so the
host never shares a staged DLL between it and another project.

| Group | What it is | Benchmarks |
| --- | --- | --- |
| `minimal_scene` | One cube, one camera, one light, spinning; its mesh and material are files under `res`. The Rust project also loads `pill_spline` and depends on its crate, so a module edit cascades into a project reload. | `host_startup`, `editor_startup`, `editor_scene_startup`, `development_clean_build_and_launch`, `shipping_release_build`, `hot_reload` |
| `ecs_performance` | 100,000 pills moved through a curl noise field every frame, with a tuning overlay. | `pills_iteration`, `pills_windowed` |
| `open_world` | A blank world whose camera rides a spline, recording every frame of the ride. Content added to the project is the workload; there is no C# twin yet. Not in Git. | `flythrough` |
| `bistro` | The Bistro Exterior scene, with the camera on a rail down the main street. `fetch_bistro.py` downloads its assets first. Rust only. | `flythrough --project devops/benchmarks/projects/bistro/bistro_rust` |

`development_incremental_build` builds the engine's own packages and runs no
project. `--project DIR` points a run at the group's C# twin, or at any other
project. The project is stored with the run as a parameter, so a comparison
against a run on another project lists that difference beside its verdict.

### Live capture

A capture can also be watched while it is recorded, the way Tracy watches a
scope timeline. The engine listens on a local socket and streams the same JSON
lines the export files hold:

```powershell
$env:PILL_PROFILING_STREAM_PORT = "9090"                       # off when unset or 0
$env:PILL_PROFILING_CHANNELS = "frame_time,entity_count,system_durations,scopes"
python devops/benchmarks/pill-mark.py serve           # prints the live URL
```

The socket streams the same pill-capture version 3 lines the export files
hold. Naming a channel there turns its source on, so `scopes` switches scope
recording on for the connection; with no list it takes what is already on.

A browser build cannot open that native socket, so its page streams the same
pill-capture v3 lines to `pill-mark serve` over a WebSocket instead. Start the
server first, then open the game page with the stream URL and channels in its
query string:

```text
http://127.0.0.1:8080/?profiling_stream=ws://127.0.0.1:5180/api/ingest&profiling_channels=frame_time,gpu_pass_times
```

Without the `profiling_stream` parameter no capture sink is installed and the
page sends nothing. The page connects to the server's `/api/ingest` endpoint;
the server accepts loopback origins only, writes each received line to a new
file under `local/pill-mark/ingest/` (`web_capture_<timestamp>.jsonl`) and
registers the file so the live page's capture list shows it without a reload.
Select it with the **growing file** source to watch the capture arrive. A full
browser send buffer drops and counts lines rather than queueing without bound,
and a closed connection reopens and resends the format and table lines. The
capture exists only while `pill-mark serve` is running and the game page is
open; Tracy still cannot attach to a browser build.

The page is `http://127.0.0.1:<port>/live` (also linked from the sidebar). The
source picker connects a running app on `127.0.0.1:9090` by default, follows a
capture file as it grows, or loads a whole capture file once:

- **Whole capture file** reads the file through `GET /api/capture?file=…` up
  to the named 64 MiB whole-file budget, so the overview, timeline and metric
  rows cover the whole trace. A larger file is refused with an error naming the
  budget. Frames and metric series are kept; stored scope columns obey the
  memory budget below and shade any trimmed time range.
- **The capture list** is filled by `/api/captures`: stored run captures,
  project `.jsonl` traces under `devops/benchmarks/projects/` (skipping build
  trees), and files previously opened by path, including a browser capture
  streamed to `/api/ingest`. It refreshes while the page is open, so a new
  ingest file appears without a reload. A file dropped onto the page is loaded
  with `File.text()` and stays in a session-only "dropped" group.
- Typing a path or picking a list entry fills the same source field. Dropped
  files have no server path, so they remain session-only.
- A stored run's capture opens from the live page URL query: `?benchmark=<name>&run=<run id>`
  resolves that run's first attached capture through `/api/captures`, and
  `?file=<path>` loads a capture file directly. The report page's stored-run
  link uses the benchmark/run form when the measurement has `attachments.capture.files`.

The page draws one Tracy-style timeline:

- **The timeline**: a WebGL2 canvas draws nested scope blocks per thread and a
  stacked 2D canvas draws the time axis, overview, frame row, thread headers,
  labels, measure range and tooltips. The frame thread comes first, then the
  other threads in first-seen order, with collapsible headers. Colors follow
  the thread unless a scope node carries an explicit color; a node can also
  carry a name (for example a runtime system name) and its scopes can carry
  text. The wheel zooms around the pointer in nanoseconds, right drag pans
  (the context menu is suppressed), left drag measures a range and shows its
  length, and double-click fits a saved capture or resumes follow. Hovering a
  scope shows its name, `file:line`, function, thread, execution time, percent
  of the node's mean and self time, plus its text lines; a merged block shows
  its count and total time; a frame shows its number and length. When there are
  no scopes the panel says why: the `scopes` channel's missing reason first,
  otherwise `no scopes recorded`. Without WebGL2 it shows a plain message and
  draws no fallback blocks.
- **Follow mode**: a fixed 100 ms width (the default) scrolls with the newest
  frame and never rescales while a live capture streams. Wheel zoom or a drag
  stops following, and the **Follow** button resumes it. A saved capture opens
  fitted once.
- **Metric rows**: under the thread rows, one row per metric series grouped
  under a collapsible channel header. Values sit at their frame's end time;
  histograms draw as lines with points and gauges as step lines carrying the
  previous value. Each row shows its visible minimum and maximum, rows and
  channels collapse and keep their state for the session, and hovering a plot
  shows time, value and change from the previous sample.
- **Markers and shading**: the frame row shows frame bands with number and
  length, drop markers (`↓N`) when the recorder reported dropped scopes, and
  the render-graph markers. Shading marks the trimmed scope range across the
  timeline and metric rows.
- **The readouts**: the last frame's scopes by self time, the last GPU timing of
  every pass, the channel states (gathered or missing, with the reason the
  engine gave), and the capture's counters.
- **The render graph**: the frame row shows one marker per surface at every
  graph change (with its one-line change summary), even when the capture has no
  scopes. Clicking a marker opens the graph panel with the surface picker,
  version picker, frame context, node-link dependency graph with
  resource-labelled edges, pass cards for `captured: true` documents, and
  node/resource tables including dropped reasons. A structure-only document
  says the per-pass detail was not captured; a capture with no graph says the
  renderer emitted none. The panel shows the record's change frame beside
  `timings.frame_sequence` and explains an empty `cost.gpu_ms` when GPU timing
  did not run. The pop-out tab reloads a loaded file from `file`/`n`/`surface`,
  while a live pop-out receives one same-origin snapshot and never opens a
  second `/api/live` connection.

**Pause** keeps the stream connected while freezing the current view; new
records keep arriving in the background and **Resume** catches up. Captured
scopes live in per-thread typed columns under a memory budget (1 GiB by
default); once the estimate passes it, the oldest frames' scopes are dropped
and their time range is shaded, while frames and metric series stay. Whole-file
loads are refused past the 64 MiB file budget before loading.

Every record names its frame, so the views agree on what "frame 812" is:

- a frame record (`{"kind":"frame","n":812,"t_ns":…,"values":…,"scope_totals":…,"drops":…}`)
  closes each measured frame and carries its metric ids, scope totals and drop
  count; a `late_values` record names the earlier frame it merges into, and a
  `dropped` record reports scopes the recorder dropped before writing the batch.

Naming `gpu_pass_times` in `PILL_PROFILING_CHANNELS` adds one series per pass,
`renderer.gpu_pass_ms{pass=…}`, and the frame's total as `renderer.gpu_ms`,
every frame the timing is read back. A connected Tracy profiler also turns GPU
timing on. The `flythrough` and pills benchmarks name the channel for windowed
runs.

- **One client, newest wins.** A page reload reconnects and the app keeps
  running; a second viewer replaces the first.
- **A slow client never slows a frame.** Lines go through a bounded queue to a
  writer thread; a full queue drops lines instead of blocking, so a stalled
  viewer costs the game nothing.
- **Late joiners get the tables.** The header, channel and metric tables and the
  call-site, thread and scope-node tables are replayed to a client that connects
  mid-run, so its values and scopes resolve.
- **Volume.** The scopes channel is about 16 KB per frame (~1 MB/s at 60 fps);
  the metric channels alone are a few hundred bytes per frame. Leave `scopes` out
  of `PILL_PROFILING_CHANNELS` when the graph is what matters, or shorten the ride.
- **The stream is a view, not the record.** A benchmark still writes the
  export files; the socket is for watching. It listens on the loopback address
  only; a viewer on another machine reaches it through an SSH tunnel (for
  example `ssh -L 9090:127.0.0.1:9090 <machine>`).

Shared flags on every benchmark: `--repetitions N`, `--label TEXT`,
`--note TEXT`, `--compare-to SELECTOR`, `--no-save`, `--json`, `--verbose`
(echo the driven process's output), `--timeout-scale F`,
`--measurements-dir DIR` (the store, see [The measurement file](#the-measurement-file)).
The host-driving benchmarks also take `--project DIR` and `--skip-build`; the
pills benchmarks take `--profile release|release-fast`, the startup ones
`--profile dev|development-optimized`. `pill-mark.py run <name> --help` lists
everything.

The pills benchmarks measure the **shipping** build on purpose: iteration is
what a player's machine does, so it is a release profile with the project
linked in (`release` by default, `release-fast` for throughput), and the same
numbers from a development build measure debug code. The startup benchmarks
measure **development** builds on purpose: they time the development host and
the editor, which are development tools.

### Things to know

- **One host at a time.** Every host-driving benchmark takes the same
  machine-wide host lock as the `devops/tests/` suites, and clears stray
  `pill_standalone` and `pill_editor` processes. A benchmark started while a
  suite runs waits for it.
- **A pills run regenerates the shipping bundle.** The committed bundle is a
  project-agnostic stub, so a measured run generates it from the project (that
  is what `pill.py build` does), builds, measures, and puts the stub back
  in a `finally`. Each run therefore relinks the shipping binary; use
  `--skip-build` for repeats against the same build, and expect a generation
  left behind only if the benchmark process itself is killed.
- **Builds re-split the shared DLLs.** Building `pill_standalone` after
  `pill_editor` leaves the editor loading mismatched `pill_core.dll` copies.
  `editor_startup` therefore builds the editor right before it launches it, and
  `development_incremental_build` warns that it leaves the editor stale.
  `editor_scene_startup` builds nothing by default and runs the binary that is
  already there, so run it right after an editor build or pass its `--build`.
- **Warm runs.** The startup benchmarks throw away one launch first, so the
  startup cargo batch is a no-op in every measured launch. `--no-warmup`
  measures the first launch too.
- **Cold runs keep your build.** `development_clean_build_and_launch` and a
  cold `shipping_release_build` need the build directories gone, so they
  rename them to
  `<name>.pill-mark_set_aside` (`modules/target/debug` and `modules/target/hot`;
  the project's `build/build_meta/pill_build_data`), build from nothing,
  delete what they built and rename the originals back. A run that was killed
  leaves the `.pill-mark_set_aside` folders behind, and the next run puts them
  back before it starts. Both need the disk space of one more build.
- **Shipping leaves the tree as it was.** Generating the shipping bundle
  rewrites `build/pill_shipping_bundle/` and `modules/Cargo.lock`;
  `shipping_release_build` gives both their bytes from before the run back, and
  deletes the dated artifact folders it created (`--keep-artifacts` keeps
  them). It takes the host lock, but leaves running editors alone.
- **Build reports.** Both build benchmarks copy every cargo timings report
  they read beside the run's measurement, to
  `<store>/<benchmark>/<run id>/repetition_<n>/` (under `local/pill-mark/`
  with `--no-save`). The run's `attachments` name each copy, with every unit
  and the critical path of each build.

### Importing a capture or trace

Any pill-capture version 3 export or game trace can become a stored PillMark
run, so the dashboard, history and `compare` see it beside the benchmarks:

```powershell
python devops/benchmarks/pill-mark.py import open_world_trace.jsonl --label "before lighting"
python devops/benchmarks/pill-mark.py import open_world_trace.jsonl --json --measurements-dir D:/bench_results
```

`import` derives the benchmark name from the header's `trace` name (or the
file stem, sanitized), writes one measurement metric per capture metric with
its samples and summary (mean, median/p50, p95, p99 and worst), and records
`percentile_95` and `percentile_99` beside the summary's existing fields. Units
come from the capture's metric table (or an `_ms` name suffix); timing and byte
units default to lower-is-better, `fps` to higher, and counts and ratios to no
direction. Every metric channel becomes one breakdown, and a scope node table
adds per-scope inclusive, self and calls metrics. The capture file is copied
into the run's attachment folder and named in `attachments.capture.files`, so
the viewer's capture list can open it. A file that is not a readable
capture older than version 3 is refused with a clear error and nothing is
stored.

### The engine's capture export

Log lines give a benchmark a few numbers per run. The engine's capture
(`pill_core::capture`) sees every declared metric: the loop's period
(`engine.loop_period_ms`, one frame's start to the next), the frontend's frame
up to the end of the systems (`engine.frame_time_ms`), the draw and present a
windowed driver does after it (`engine.present_time_ms`), the engine pass
(`ecs.frame_time_ms`), the world gauges (`ecs.entities`,
`ecs.storage.archetypes`, `ecs.systems`, `ecs.components`,
`ecs.memory_estimate_kb`), every system's run as
`ecs.system_time_ms{system=<name>}`, and the renderer's GPU and draw metrics.

The three frame timings are different numbers and none of them can stand in for
another: the period is the whole loop and only it gives the rate the demo runs
at, the frontend's frame is the engine's work for one frame, and the engine
pass is the systems inside that.

Start a host with `PILL_PROFILING_OUTPUT_FILE=<file>` and, when only some channels are
wanted, `PILL_PROFILING_CHANNELS=<comma-separated names>`. The capture appends
pill-capture version 3 JSON lines to that file:

```
{"kind":"header","format":"pill-capture","version":3,"pid":4242,"source":"export"}
{"kind":"channel","name":"frame_time","state":"gathered"}
{"kind":"metric","id":6,"name":"engine.frame_time_ms","type":"histogram","unit":"ms",
 "description":"…","channel":"frame_time"}
{"kind":"frame","n":61,"t_ns":250000,"values":[[6,16.61]],"scope_totals":[]}
{"kind":"late_values","n":58,"values":[[5,"opaque",0.42]]}
```

A channel is a name: the built-in channels are `fps`, `frame_time`,
`entity_count`, `archetype_count`, `component_count`, `system_count`,
`memory`, `system_durations`, `gpu_pass_times`, `gpu_draw_calls`,
`gpu_render_graph`, `gpu_render_graph_detail` and `scopes`, and a project metric
may declare its own channel. Naming a channel explicitly switches its source on for the
capture's duration (`scopes` turns scope recording on, `gpu_pass_times` turns
GPU profiling on) while no list takes what is already switched on. A channel
with no source in the build is written once as `missing` with its reason, and
the run carries on.

`gpu_render_graph` writes a `render_graph` record when a surface's graph
content changes; `gpu_render_graph_detail` writes one full `captured: true`
record per stable graph version after 30 drawn frames, at that version's
change frame, with a single-surface document whose `timings.frame_sequence`
comes from the GPU profiler. Naming the detail channel does not switch GPU
timing on, so `cost.gpu_ms` stays null unless `gpu_pass_times` or Tracy is
active; a structure record has `captured: false`, and the detail record
upgrades the same `(surface, n)` version in the live model. A
`pill-mark/core/metrics_export.py` reads the file incrementally. Each
`read_new()` returns exactly what arrived since the previous call: call it once
to discard a warm-up, then once per window. Metric ids and scope nodes are
cached across windows, frame `values` become histogram and gauge samples
(`histogram`, `histogram_by_frame`, `gauge`, `gauge_by_frame`, `metric_names`)
and `late_values` merge into the frame they name. A metric declared through
`pill_core::capture` shows up under its channel with nothing else to change.

### The scope tree

`PILL__ENGINE__SCOPE_PROFILING__LEVEL=standard` (the `level:` of the
`engine.scope_profiling` table, unset by default) makes the capture carry the
frame's tree of scopes. The benchmark's own project writes:

```yaml
engine:
  scope_profiling:
    level: standard
    targets:                       # optional: a level per module path
      pill_renderer: off
```

```
{"kind":"frame","n":61,"t_ns":250000,"values":[[6,16.61]],"scope_totals":[[17,2.1,1.9,1]],"drops":0}
{"kind":"call_site","id":3,"name":"system: curl_noise","function":"…","file":"…","line":2470,"lane":"coarse"}
{"kind":"thread","id":0,"name":"main","root":"frame"}
{"kind":"thread","id":1,"name":"pill worker 0","root":"other"}
{"kind":"scope_node","node":17,"parent":4,"call_site":3,"name":"system: curl_noise","color":3100639}
{"kind":"scope_batch","n":61,"th":0,"t0":1000,"s":[7],"node":[17],"p":[6],"b":[0],"e":[249000],"text":[[0,"Group: 20/20\n4450 entities in this group"]]}
{"kind":"dropped","n":61,"count":2,"total":5}
```

A frame's `scope_totals` rows carry one inclusive, self and calls value per
node, and `drops` is the number of scopes the recorder dropped in that frame.
The call-site, thread and scope-node tables are written once; a `scope_node`
may add an explicit `name` and `color`. The ECS pool's threads are named
`pill worker N` and the job pool's `pill-job-N`. Each `scope_batch` holds one thread's
finished scopes for one frame: `n` frame number, `th` thread id, `t0` the base
time in nanoseconds, then `s` scope ids, `node` node ids, `p` parent indices
(0 is a root), and `b`/`e` begin/end relative to `t0`. Its sparse `text`
column pairs a scope index with a string joined from the scope's text lines and
cut at 256 bytes on a UTF-8 boundary with `…`. A `dropped` record reports the
scopes and total left out in that frame before the batch was written. Naming
`scopes` in `PILL_PROFILING_CHANNELS` or a trace turns scope recording on for
that capture's duration and restores the previous level when it ends.
`detailed` records the per-entity scopes too.

`pills_iteration` and `pills_windowed` record one metric per node (inclusive
mean and p95, self mean and calls mean), one tree breakdown per node whose
phases are its children plus a `self` phase, one per root thread kind, and a
`systems` breakdown. `--no-scopes` runs the same benchmark with the recorder
off. An A/B across the two records `scope_profiling` as a parameter, and a
comparison across levels prints a warning beside the parameter report: its
verdicts cross a measurement level, not only the code.

The profiling cargo features are one umbrella with levels: `profiling`
compiles the scope recorder behind the `scopes` channel and the scope tree,
`profiling-tracy` adds the Tracy backend and the Tracy plots, and
`profiling-fine` adds the per-entity lane. The capture's metrics work in every
build; without `profiling` the `scopes` channel is reported missing.
`pills_iteration`, `pills_windowed` and `flythrough --scopes` build with
`profiling` and record `profiling_feature=on`; capture-export-only runs record
`profiling_feature=off`. A comparison across the two reports the parameter
difference beside its parameter list.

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
python devops/benchmarks/pill-mark.py run development_clean_build_and_launch --label before --measurements-dir D:/bench_results
python devops/benchmarks/pill-mark.py compare development_clean_build_and_launch --measurements-dir D:/bench_results
python devops/benchmarks/pill-mark.py serve --open --measurements-dir D:/bench_results
```

Every benchmark writes the same shape:

```jsonc
{
  "format": "pill-mark-measurement", "schema_version": 1,
  "benchmark": "host_startup", "title": "Host startup", "description": "...",
  "run_id": "host_startup_2026-11-29_00-22-07",
  "timestamp": "2026-11-29T00:22:07+01:00", "label": "after",
  "parameters": { "repetitions": 5, "project": "devops/benchmarks/projects/minimal_scene/minimal_scene_rust", ... },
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
    { "id": "module_loads", "label": "Modules in load order", "unit": "ms",
      "metric_ids": ["module.pill_rendering.total", ...],
      "total_metric_id": null,
      "parent_metric_id": "phase.module_loads" }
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

`parent_metric_id` is where a breakdown sits in a report's tree: the metric it
splits from the outside (the modules the `module loads` phase loaded name
`phase.module_loads`). A breakdown of one total's own phases needs only
`total_metric_id`, and its phases hang under that total. `show`, and the table
`run` prints at the end, are that tree: each total, its phases under it in the
order the launch produced them, and each phase's own breakdown under the phase.
`compare` prints the same tree, with a `regressed:` line above it; `--top N`
shows the loudest N changes instead, in verdict order.

## Log tokens: what the numbers were read from

Every number comes from a line the engine printed, so a renamed or dropped line
is not a small thing: the phase it marks silently folds into the phase before
it, and the metric keeps its name with a different meaning. A measurement that
hides this reads as an improvement.

A benchmark therefore declares the lines it reads as **log tokens**
(`pill-mark/core/log_tokens.py`) and hands each finished launch's output to
`context.check_log_tokens(lines, tokens)`. The runner writes the verdict into
the measurement whatever the benchmark did:

- `log_tokens.missing`, one sample per launch: how many of the tokens were
  absent. Zero means the contract the numbers rest on held; `better` is lower,
  so a comparison flags a run that started losing lines.
- the `log_tokens` attachment: how many launches ran, and for each missing
  token its label, the pattern it looks for, which it feeds, and how many
  launches lacked it.
- a note naming the missing tokens, so a listing shows it too.

The run report ends with the verdict, the report of a clean run confirming it:

```
  log tokens: 14 of 14 matched (the log lines this benchmark reads are unchanged)
```

and a drifted one naming what went:

```
  log tokens: 8 of 9 matched — these did not appear, so the phases they mark may have drifted:
    - the analytics table  [2 of 2 launch(es)]
        pattern: BUILD / LINK / HOT-RELOAD ANALYTICS
        The per-module build, stage, load and init times the host reports.
```

The viewer shows the same thing above the headline tiles: a quiet line when
everything matched, an amber banner listing each missing token with its pattern
when not. Which benchmarks check what: the startup family (`host_startup`,
`editor_startup`, `editor_scene_startup`,
`development_clean_build_and_launch`) checks its milestones plus the module-timing
and analytics lines; `hot_reload` checks the lines each reload's phases and
bodies come from; `shipping_release_build` checks its build's milestones;
`pills_iteration` and `pills_windowed` check the project loop.
`development_incremental_build` reads cargo's
timings reports rather than log lines, so it declares none — and a run that
declares none records no verdict, so nothing claims a check it did not do.

A token is matched anywhere in the launch's output, not at a position: the order
a benchmark reads its own timeline in is that benchmark's business. Write the
pattern as a substring, or compile it when a line may be one of several
(`re.compile("loadable artifact loaded|watching for source changes")`) — a plain
string is a substring, so regex syntax in it is literal.

## How runs are compared

A comparison is computed in one place, `pill-mark/core/comparison.py`.
The CLI prints it and the viewer asks the server for it, so the two never
disagree. For each metric:

1. The centre is the **median**. Its uncertainty is a bootstrap 95% interval,
   with a fixed seed so the same two files always give the same answer.
2. A change smaller than **3%** of the baseline median, or smaller than the
   unit's absolute floor (10 µs for time units, plus small floors for fps,
   count, percent, bytes and ratio), is *unchanged*.
3. With fewer than **5 samples** on either side the change is reported as
   *too few samples*: never trust a verdict from a smoke run.
4. Otherwise a two-sided **Mann-Whitney U** test decides. It is exact for small
   tie-free samples and uses the normal approximation otherwise. When p ≥ 0.05
   the change is *within noise*; when p < 0.05 it is *improved* or *regressed*,
   depending on the metric's direction.

Both the threshold and the test are needed. Two back-to-back runs of identical
code routinely differ by more than 3%, and a long enough run makes a 0.3%
change "significant"; the absolute floor keeps 1 µs → 2 µs from reading as a
regression. The comparison also lists the parameters and environment fields
that differ between the two runs (another profile, power plan or toolchain),
because those explain more regressions than code does. A startup run records a
`timing_source` parameter (`capture` when the host's own metrics were read from
the capture, `log` when the log timeline was parsed); `editor_startup`,
`editor_scene_startup`, `development_clean_build_and_launch` and `hot_reload`
carry it. A comparison across the switch keeps the metric ids and prints a
warning beside the verdict, as it does for a `scope_profiling` level change.

`pill-mark.py self-test` checks the statistics, the verdicts and the log parsers
against known answers in about a second. Run it after changing
`pill-mark/core/`.

## Adding a benchmark

Create `devops/benchmarks/scenarios/<name>.py`. The CLI and the viewer find it by
its file name:

```python
import sys
from pathlib import Path

# The framework is PillMark's own `core` package under `devops/benchmarks/pill-mark/`.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

from core import runner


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
  analytics table and cargo's rebuilt-crate lines, used for readiness tokens
  and as the fallback when a capture export is absent.
- `startup_timeline`: milestones, module timings and the host's analytics, and
  the capture-backed variants (`capture_startup_metrics`,
  `record_capture_module_timings`, `record_capture_startup_analytics`) that read
  the host's `host.*` metrics while keeping the stored metric ids.
- `metrics_export`: reading a capture export (`MetricsExportReader`,
  `read_whole_capture`), including `named_values`/`labelled_histogram` for
  metric lookups by name and label.
- `log_tokens`: the lines a benchmark reads, checked launch by launch so a
  drifted line is reported instead of silently changing what a metric means
  (`context.check_log_tokens(lines, startup_log_tokens(MILESTONES))`).
- `cargo_timings`: reading a `cargo build --timings` report, sorting its
  crates into modules, engine crates and external crates, and recording a
  build from it.
- `build_caches`: setting build directories aside for a cold build and
  putting them back.

Raise `processes.BenchmarkFailure` when a measurement cannot be taken. The run
then stores nothing, so a partial run never shows up as a regression.
