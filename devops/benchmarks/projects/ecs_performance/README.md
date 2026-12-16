# ecs_performance

The benchmarks' ECS load: one hundred thousand pills drifting through a curl
noise field, watched through a free flying camera, with an in-game tuning
overlay. The frame time benchmarks run here.

The field is Bridson, Hourihan and Nordenstam's curl noise ("Curl Noise for
Procedural Fluid Flow", SIGGRAPH 2007): three decorrelated noise fields form a
vector potential, and each pill moves along its curl, which is divergence free -
so the pills swirl instead of bunching into sinks. A tuning overlay retunes the
field live, and the camera flies with WASD while a right-button drag looks
around. The Rust project keeps its tuning and debug overlays in `src/overlay.rs`;
the C# twin mirrors them.

`ecs_performance_rust` and `ecs_performance_csharp` run the same field, the same
system layout and the same tuning keys against the same `res` tree:

```
res/models/      the cube every pill draws
```

The cube draws with the renderer's default material
(`materials/pill.pbr.material`), a read-only resource the rendering data crate
declares. It binds no maps, so every slot reads the engine's default texture,
and the project ships no texture or material of its own.

Nothing else is in the scene: no ground, no pillars and no sky, so the swarm is
what the camera flies through and what the renderer draws.

## Benchmarks that run here

| Benchmark | Project |
| --- | --- |
| `pills_iteration` | `ecs_performance_rust`, headless: the update work of every frame |
| `pills_windowed` | `ecs_performance_rust`, in a window: the update plus the draw of every pill |

`ecs_performance_csharp` is the twin a run asks for with
`--project devops/benchmarks/projects/ecs_performance/ecs_performance_csharp`.

The entity count and the mesh every pill draws are part of the measurement:
changing `PILL_COUNT` in `src/game.rs` (Rust) or `ProjectConstants.PillCount`
(C#), or swapping `res/models/cube.obj` for another model, makes later runs
incomparable with the stored ones.

## Run it

```powershell
cd modules
$env:PROJECT_PATH = "../devops/benchmarks/projects/ecs_performance/ecs_performance_rust"
cargo run --package pill_standalone --features rendering
```

## Keys

| Keys                              | Does                      |
| --------------------------------- | ------------------------- |
| `W` `A` `S` `D`, `E`/`Q`, `Shift` | Fly, rise or sink, sprint |
| Right-drag mouse                  | Look around               |
| `T` / `G`                         | Narrow or widen the view  |
| `O` / `P`                         | Curl scale                |
| `L` / `K`                         | Attraction                |
| `M` / `N`                         | Damping                   |
| `V` / `B`                         | Curl epsilon              |
| `F3`                              | Debug draw                |
