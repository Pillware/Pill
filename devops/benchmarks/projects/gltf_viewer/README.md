# glTF viewer

One glTF model under an HDR sky, for checking materials and lighting by eye. No benchmark runs it.

```bash
python3 devops/benchmarks/projects/gltf_viewer/fetch_assets.py
python3 devops/tools/pill.py run devops/benchmarks/projects/gltf_viewer/gltf_viewer_rust
```

- `PILL_GLTF`: the `.gltf` or `.glb` to show (default `local/assets/gltf/DamagedHelmet.glb`). `local/assets/gltf/Fox.glb` is animated.
- `PILL_SKY`: the `.hdr` panorama (default `local/assets/hdri/studio_small_08_1k.hdr`).
- `PILL_SCREENSHOT=<png>` writes drawn frame `PILL_SCREENSHOT_FRAME` (default 10) to a file. It works in every project `pill_renderer` draws.
- Left mouse button: orbit. Wheel or two-finger swipe: zoom. X: FXAA. C: next animation clip.
- Not read from the glTF: occlusion maps.

## Attribution

- DamagedHelmet: ctxwing (CC BY 4.0), after theblueturtle_ (CC BY-NC 4.0)
- Fox: PixelMannen (CC0 1.0), rigged and animated by tomkranis (CC BY 4.0), converted by AsoboStudio and scurest (CC BY 4.0)
- MetalRoughSpheresNoTextures: Khronos glTF Sample Assets, CC0 1.0
- studio_small_08, san_giuseppe_bridge: Poly Haven, CC0 1.0
