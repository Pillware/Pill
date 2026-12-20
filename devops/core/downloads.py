"""
Downloads of test and benchmark assets, shared by the `fetch_*.py` scripts.

REQUIREMENTS: Python 3.8+ (standard library only).

USAGE
  from core.downloads import download

--- SCRIPT ---
"""

import urllib.request
from pathlib import Path

# Poly Haven refuses urllib's default client name.
USER_AGENT = "asset-fetch/1.0"


def download(url: str, target: Path, expected_size: int = 0) -> int:
    """Downloads `url` to `target`; returns the bytes fetched, 0 when `target` is already there.

    With an `expected_size`, a file of another size is fetched again and a download of another
    size raises `RuntimeError`.
    """
    if target.exists() and target.stat().st_size > 0 and expected_size in (0, target.stat().st_size):
        return 0
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(request, timeout=120) as response:
        data = response.read()
    if expected_size and len(data) != expected_size:
        raise RuntimeError(f"{url}: got {len(data)} bytes, expected {expected_size}")
    target.parent.mkdir(parents=True, exist_ok=True)
    partial = target.with_name(target.name + ".part")
    partial.write_bytes(data)
    partial.replace(target)
    return len(data)
