# minimal_scene

The benchmarks' smallest drawn scene: one cube, one camera, one light,
spinning. Startup, build and reload measurements run here, so what they
measure is the engine's own cost rather than a scene's.

`minimal_scene_rust` and `minimal_scene_csharp` are the same scene, and both
read the cube's mesh and material from **files under `res`**, not from code:

```
res/models/cube.obj          the mesh, with a committed .meta holding its guid
res/materials/cube.material  a material naming the PBR shader by guid
```

## Benchmarks that run here

| Benchmark | Project |
| --- | --- |
| `host_startup`, `editor_startup`, `editor_scene_startup` | `minimal_scene_rust` |
| `development_clean_build_and_launch`, `shipping_release_build` | `minimal_scene_rust` |
| `hot_reload` | `minimal_scene_rust`, which it edits |

`minimal_scene_csharp` is the twin a run asks for with
`--project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp`.

## What `hot_reload` relies on

- **The project edit:** the `SPIN_RATES_RADIANS_PER_SECOND` line in
  `minimal_scene_rust/src/lib.rs`, whose X rate the benchmark moves between
  `0.6` and `0.5`. Keep that line in its one-line form.
- **The module edit:** `minimal_scene_rust` loads `pill_spline` and depends on
  its crate in `Cargo.toml` without naming anything from it. The host reloads a
  project after a module swap only when the project depends on that crate, so
  this is what makes an edit to `pill_spline` cascade into a project reload. The
  C# twin loads no `pill_spline`.

Every edit is restored when the benchmark ends.

## Run it

```powershell
cd modules
$env:PROJECT_PATH = "../devops/benchmarks/projects/minimal_scene/minimal_scene_rust"
cargo run --package pill_standalone --features rendering
```

Point `PROJECT_PATH` at `minimal_scene_csharp` for the managed twin.
