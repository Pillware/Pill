# Bistro (Exterior)

PillMark `flythrough` project: Bistro Exterior from glTF + KTX2. The camera rides a rail down the main street, along the side street and round the plaza fountain.

```bash
python3 devops/benchmarks/projects/bistro/fetch_bistro.py
python3 devops/benchmarks/pill-mark.py run flythrough --project devops/benchmarks/projects/bistro/bistro_rust
```

- Assets (546 MB) go to `local/assets/bistro/`, which is gitignored. `PILL_BISTRO_DIR` overrides the folder.
- `PILL_BISTRO_MAX_TEXTURE=<edge>` halves textures at load until their longer edge is at most `<edge>`.
- Loading uses `pill_assets` features `gltf_scene` and `ktx2`. KTX2 (Basis UASTC) is transcoded to RGBA8 at load time.

## Attribution

- Amazon Lumberyard Bistro, Open Research Content Archive (ORCA), NVIDIA, CC BY 4.0: https://developer.nvidia.com/orca/amazon-lumberyard-bistro
- glTF + KTX2 conversion: https://github.com/qian-o/GLTF-Assets (`Bistro/`), CC BY 4.0
