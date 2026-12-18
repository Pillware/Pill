#!/usr/bin/env python3
"""
Downloads Amazon Lumberyard Bistro (Exterior) as glTF + KTX2 for the bistro project.

DESCRIPTION
    Fetches `BistroExterior.gltf` from the qian-o/GLTF-Assets conversion, its
    geometry buffer (a Git LFS object) and only the KTX2 textures the exterior
    references, into `local/assets/bistro/` (gitignored). Files already present
    with the expected size are skipped, so a second run downloads nothing.

    Amazon Lumberyard Bistro, Open Research Content Archive (ORCA), CC BY 4.0.
    glTF + KTX2 conversion: https://github.com/qian-o/GLTF-Assets (CC BY 4.0).

USAGE
    python devops/benchmarks/projects/bistro/fetch_bistro.py [--out DIR]
"""

# Standard library
import argparse
import json
import sys
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

RAW = "https://raw.githubusercontent.com/qian-o/GLTF-Assets/main/Bistro/"
LFS = "https://media.githubusercontent.com/media/qian-o/GLTF-Assets/main/Bistro/"
GLTF = "BistroExterior.gltf"
PARALLEL_DOWNLOADS = 16
REPOSITORY = Path(__file__).resolve().parents[4]
DEFAULT_OUT = REPOSITORY / "local" / "assets" / "bistro"


def download(base: str, relative: str, out: Path, expected_size: int = 0) -> int:
    """Downloads `base + relative` to `out / relative`; returns the bytes fetched (0 when skipped)."""
    target = out / relative
    if target.exists() and target.stat().st_size > 0 and (expected_size == 0 or target.stat().st_size == expected_size):
        return 0
    target.parent.mkdir(parents=True, exist_ok=True)
    url = base + urllib.parse.quote(relative)
    with urllib.request.urlopen(url, timeout=120) as response:
        data = response.read()
    if expected_size and len(data) != expected_size:
        raise RuntimeError(f"{relative}: got {len(data)} bytes, the glTF declares {expected_size}")
    partial = target.with_name(target.name + ".part")
    partial.write_bytes(data)
    partial.replace(target)
    return len(data)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help=f"destination (default: {DEFAULT_OUT})")
    arguments = parser.parse_args()
    out = arguments.out

    fetched = download(RAW, GLTF, out)
    document = json.loads((out / GLTF).read_text(encoding="utf-8"))
    buffers = [(buffer["uri"], buffer["byteLength"]) for buffer in document.get("buffers", []) if "uri" in buffer]
    images = sorted({image["uri"] for image in document.get("images", []) if "uri" in image})

    jobs = [(LFS, uri, size) for uri, size in buffers] + [(RAW, uri, 0) for uri in images]
    with ThreadPoolExecutor(PARALLEL_DOWNLOADS) as pool:
        sizes = list(pool.map(lambda job: download(job[0], job[1], out, job[2]), jobs))
    fetched += sum(sizes)

    on_disk = sum((out / relative).stat().st_size for _, relative, _ in jobs) + (out / GLTF).stat().st_size
    print(f"bistro: {len(buffers)} buffer(s), {len(images)} texture(s), {on_disk / 1e6:.1f} MB in {out}")
    print(f"bistro: downloaded {fetched / 1e6:.1f} MB this run")
    return 0


if __name__ == "__main__":
    sys.exit(main())
