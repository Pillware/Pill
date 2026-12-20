#!/usr/bin/env python3
"""
Downloads the models and skies the glTF viewer and Bistro are checked with.

DESCRIPTION
    Fetches three Khronos sample models and two Poly Haven panoramas into
    `local/assets/` (gitignored). A file already present with the expected size
    is skipped, so a second run downloads nothing.

    DamagedHelmet: ctxwing (CC BY 4.0), after theblueturtle_ (CC BY-NC 4.0).
    Fox: PixelMannen (CC0 1.0), animated by tomkranis, converted by AsoboStudio
    and scurest (CC BY 4.0).
    MetalRoughSpheresNoTextures: Khronos glTF Sample Assets, CC0 1.0.
    studio_small_08, san_giuseppe_bridge: Poly Haven, CC0 1.0.

USAGE
    python devops/benchmarks/projects/gltf_viewer/fetch_assets.py [--out DIR]
"""

# Standard library
import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from core.downloads import download
from core.paths import REPOSITORY_ROOT

KHRONOS = "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/main/Models"
POLY_HAVEN = "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/1k"
DEFAULT_OUT = REPOSITORY_ROOT / "local" / "assets"

# Destination under the assets folder, source, size in bytes.
FILES = [
    ("gltf/DamagedHelmet.glb", f"{KHRONOS}/DamagedHelmet/glTF-Binary/DamagedHelmet.glb", 3_773_916),
    ("gltf/Fox.glb", f"{KHRONOS}/Fox/glTF-Binary/Fox.glb", 162_852),
    (
        "gltf/MetalRoughSpheresNoTextures.glb",
        f"{KHRONOS}/MetalRoughSpheresNoTextures/glTF-Binary/MetalRoughSpheresNoTextures.glb",
        291_316,
    ),
    ("hdri/studio_small_08_1k.hdr", f"{POLY_HAVEN}/studio_small_08_1k.hdr", 1_508_872),
    ("hdri/san_giuseppe_bridge_1k.hdr", f"{POLY_HAVEN}/san_giuseppe_bridge_1k.hdr", 1_567_633),
]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help=f"destination (default: {DEFAULT_OUT})")
    arguments = parser.parse_args()
    fetched = sum(download(url, arguments.out / name, size) for name, url, size in FILES)
    print(f"{len(FILES)} files in {arguments.out}, {fetched / 1e6:.1f} MB downloaded this run")
    return 0


if __name__ == "__main__":
    sys.exit(main())
