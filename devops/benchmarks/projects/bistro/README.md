# Bistro (Exterior)

PillMark `flythrough` project: Bistro Exterior from glTF + KTX2. The camera rides a rail down the main street, along the side street and round the plaza fountain.

```bash
python3 devops/benchmarks/projects/bistro/fetch_bistro.py
python3 devops/benchmarks/projects/gltf_viewer/fetch_assets.py
python3 devops/benchmarks/pill-mark.py run flythrough --project devops/benchmarks/projects/bistro/bistro_rust --profile development-optimized
```

- Fly camera: WASD moves, Q/E sink and rise, left Shift goes 4 times faster, a mouse drag or a two-finger touchpad swipe looks around. Moving or looking ends the ride. Off when `OPEN_WORLD_RIDE_SECONDS` is set, as PillMark does.
- Keys: K sun shadow, F depth of field, M motion blur, X FXAA. Shadow and FXAA start on.
- Each of the 102 meshes that glow has a point light in its colour. They cast no shadows.
- The report has frame time plus each GPU pass's p50/p95 (`renderer.gpu_pass_ms{pass}`). Every frame's per-pass GPU ms is in the run folder's `ride_N.metrics.jsonl`.
- `--profile development-optimized`: under `dev` the scene load takes about 200 s, longer than the ride timeout.
- Assets (546 MB) go to `local/assets/bistro/`, which is gitignored. `PILL_BISTRO_DIR` overrides the folder.
- `PILL_BISTRO_SKY` names the sky in `local/assets/hdri/` (`gltf_viewer/fetch_assets.py` gets them): `san_giuseppe_bridge` (default), `studio_small_08`, or `none` for flat light. A sky that is not there logs a warning and leaves the flat light.
- `--max-texture <edge>` (`PILL_BISTRO_MAX_TEXTURE`) halves textures at load until their longer edge is at most `<edge>`.
- `--swap-at-s <s>` (`PILL_BISTRO_SWAP_AT_S`) unloads every other texture `<s>` s after the scene is in and loads them back 5 s later.
- The normal maps store red and green only, so blue is computed. Green points down the image in 91 of the 104 maps with relief, and is negated in all of them.
- Loading uses `pill_assets` features `gltf_scene` and `ktx2`. KTX2 (Basis UASTC) is transcoded to RGBA8 at load time.

## Attribution

- Amazon Lumberyard Bistro, Open Research Content Archive (ORCA), NVIDIA, CC BY 4.0: https://developer.nvidia.com/orca/amazon-lumberyard-bistro
- glTF + KTX2 conversion: https://github.com/qian-o/GLTF-Assets (`Bistro/`), CC BY 4.0
