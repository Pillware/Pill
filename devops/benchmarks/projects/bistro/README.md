# Bistro (Exterior)

PillMark `flythrough` project: Bistro Exterior from glTF + KTX2. The camera rides a rail down the main street, along the side street and round the plaza fountain.

```bash
python3 devops/benchmarks/projects/bistro/fetch_bistro.py
python3 devops/benchmarks/pill-mark.py run flythrough --project devops/benchmarks/projects/bistro/bistro_rust --profile development-optimized
```

- The report has frame time plus each GPU pass's p50/p95 (`renderer.gpu_pass_ms{pass}`). Every frame's per-pass GPU ms is in the run folder's `ride_N.metrics.jsonl`.
- `--profile development-optimized`: under `dev` the scene load takes about 200 s, longer than the ride timeout.
- Assets (546 MB) go to `local/assets/bistro/`, which is gitignored. `PILL_BISTRO_DIR` overrides the folder.
- `--max-texture <edge>` (`PILL_BISTRO_MAX_TEXTURE`) halves textures at load until their longer edge is at most `<edge>`.
- `--swap-at-s <s>` (`PILL_BISTRO_SWAP_AT_S`) unloads every other texture `<s>` s after the scene is in and loads them back 5 s later.
- Loading uses `pill_assets` features `gltf_scene` and `ktx2`. KTX2 (Basis UASTC) is transcoded to RGBA8 at load time.
- What was measured while tuning the renderer's background loading: [LOADING.md](LOADING.md).

## Attribution

- Amazon Lumberyard Bistro, Open Research Content Archive (ORCA), NVIDIA, CC BY 4.0: https://developer.nvidia.com/orca/amazon-lumberyard-bistro
- glTF + KTX2 conversion: https://github.com/qian-o/GLTF-Assets (`Bistro/`), CC BY 4.0
