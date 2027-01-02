# Benchmark projects

A **benchmark project** is a Pill project that exists only so the PillMark
benchmarks in `devops/benchmarks` have something to measure: a benchmark starts
a host or the editor with `PROJECT_PATH` pointing at one, sometimes edits its
files, and reads the timings from the log and the metrics export.

They are benchmark-owned rather than examples or test projects, for the same
reason the test projects are test-owned: a change made to a demo or for a suite
never moves a stored measurement.

No benchmark spells a path to one. `devops/core/projects.py` names them
(`BENCHMARK_PROJECTS`, and the roles `MINIMAL_SCENE_*`, `ECS_PERFORMANCE_*` and
`OPEN_WORLD_*`), and each benchmark takes its default `--project` from there.

Every project in this folder is built in release by the `examples` step of
`devops/ci_cd/verify.py` (`devops/tests/test_examples.py`), which walks the
folder rather than reading the table, so an engine change that breaks one fails
the gate instead of the next measurement, and a new project is built without an
edit.

| Group | What it is | Benchmarks |
| --- | --- | --- |
| [`minimal_scene/`](minimal_scene/README.md) | One cube, one camera, one light, spinning. | `host_startup`, `editor_startup`, `editor_scene_startup`, `development_clean_build_and_launch`, `shipping_release_build`, `hot_reload` |
| [`ecs_performance/`](ecs_performance/README.md) | 100,000 pills moved through a curl noise field every frame. | `pills_iteration`, `pills_windowed` |
| [`bistro/`](bistro/README.md) | The Bistro Exterior scene, with the camera on a rail down the main street. `fetch_bistro.py` downloads its assets first. | `flythrough --project devops/benchmarks/projects/bistro/bistro_rust` |
| `open_world/` | A blank world whose camera rides a spline, recording every frame. Not in Git, so a fresh clone does not have it. | `flythrough` |

## Conventions

- A group holds a Rust project and, where the scene has a managed twin, a C#
  project running the same one, named `<group>_rust` and `<group>_csharp`. The
  Rust one is the default a benchmark runs; `--project` picks the C# one.
- A project is named after its directory, and the name is unique in the
  repository. The host keys its generated wrapper and the staged DLLs by package
  name, so a project sharing a name with an example would share them too.
- A change to a project changes what a benchmark measures. Stored runs keep the
  project they ran on as a parameter, and a comparison lists it when it differs,
  but a change to a project's contents under the same path does not show there:
  say so in the next run's `--note`.
- Build output (`target/`, `build/`, `bin/`, `obj/`) is gitignored.
