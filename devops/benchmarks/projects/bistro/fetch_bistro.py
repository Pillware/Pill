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
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from core.downloads import download
from core.paths import REPOSITORY_ROOT

RAW = "https://raw.githubusercontent.com/qian-o/GLTF-Assets/main/Bistro/"
LFS = "https://media.githubusercontent.com/media/qian-o/GLTF-Assets/main/Bistro/"
GLTF = "BistroExterior.gltf"
PARALLEL_DOWNLOADS = 16
DEFAULT_OUT = REPOSITORY_ROOT / "local" / "assets" / "bistro"


def fetch(base: str, relative: str, out: Path, expected_size: int = 0) -> int:
    """Downloads `base + relative` to `out / relative`; returns the bytes fetched (0 when skipped)."""
    return download(base + urllib.parse.quote(relative), out / relative, expected_size)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help=f"destination (default: {DEFAULT_OUT})")
    arguments = parser.parse_args()
    out = arguments.out

    fetched = fetch(RAW, GLTF, out)
    document = json.loads((out / GLTF).read_text(encoding="utf-8"))
    buffers = [(buffer["uri"], buffer["byteLength"]) for buffer in document.get("buffers", []) if "uri" in buffer]
    images = sorted({image["uri"] for image in document.get("images", []) if "uri" in image})

    jobs = [(LFS, uri, size) for uri, size in buffers] + [(RAW, uri, 0) for uri in images]
    with ThreadPoolExecutor(PARALLEL_DOWNLOADS) as pool:
        sizes = list(pool.map(lambda job: fetch(job[0], job[1], out, job[2]), jobs))
    fetched += sum(sizes)

    on_disk = sum((out / relative).stat().st_size for _, relative, _ in jobs) + (out / GLTF).stat().st_size
    print(f"bistro: {len(buffers)} buffer(s), {len(images)} texture(s), {on_disk / 1e6:.1f} MB in {out}")
    print(f"bistro: downloaded {fetched / 1e6:.1f} MB this run")
    return 0


if __name__ == "__main__":
    sys.exit(main())
