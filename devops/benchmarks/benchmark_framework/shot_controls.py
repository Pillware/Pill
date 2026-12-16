"""
Editing the traced-lighting shot controls for a benchmark capture.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    The traced-lighting example keeps its `RayTracingSettings` values and its
    slow-pan speed in `src/shot_controls.rs`, so changing that source file and
    saving reaches the running development host through hot reload. This module
    parses the benchmark's `--setting name=value` arguments and patches that
    file's constants without touching anything else, so the benchmark can apply
    a sweep value, wait for the reload, capture, and restore the original text.

USAGE
    from benchmark_framework import shot_controls
    overrides = shot_controls.parse_setting_overrides(["sun_angular_radius_degrees=0"])
    patched = shot_controls.patch_source(source_text, overrides, slow_pan_speed=0.25)
"""

# Standard library
import math
import re
from typing import Dict, Optional, Sequence

# The fields of `RayTracingSettings` the example's controls file carries.
INTEGER_SETTING_FIELDS = (
    "shadow_rays_per_light",
    "shadow_lights_per_frame",
    "indirect_rays_per_pixel",
    "reflection_rays_per_pixel",
    "denoise_radius",
)
FLOAT_SETTING_FIELDS = (
    "sun_angular_radius_degrees",
    "ray_bias",
    "temporal_feedback",
    "firefly_clamp",
)
SETTING_FIELDS = INTEGER_SETTING_FIELDS + FLOAT_SETTING_FIELDS


def parse_setting_overrides(items: Sequence[str]) -> Dict[str, str]:
    """Parses repeated `NAME=VALUE` arguments into canonical Rust values.

    Raises `ValueError` for a malformed item, an unknown setting name, a value
    that is not the setting's numeric type, or a non-finite float.
    """
    overrides: Dict[str, str] = {}
    for item in items:
        name, separator, raw_value = item.partition("=")
        name = name.strip()
        raw_value = raw_value.strip()
        if not separator or not name or not raw_value:
            raise ValueError(f"setting override must be NAME=VALUE, got {item!r}")
        if name in INTEGER_SETTING_FIELDS:
            try:
                value = int(raw_value)
            except ValueError as error:
                raise ValueError(f"{name} expects an integer, got {raw_value!r}") from error
            overrides[name] = str(value)
        elif name in FLOAT_SETTING_FIELDS:
            try:
                value = float(raw_value)
            except ValueError as error:
                raise ValueError(f"{name} expects a number, got {raw_value!r}") from error
            if not math.isfinite(value):
                raise ValueError(f"{name} expects a finite number, got {raw_value!r}")
            overrides[name] = repr(value)
        else:
            raise ValueError(
                f"unknown traced setting {name!r}; expected one of {', '.join(SETTING_FIELDS)}"
            )
    return overrides


def patch_source(
    source: str,
    overrides: Optional[Dict[str, str]] = None,
    slow_pan_speed: Optional[float] = None,
) -> str:
    """Returns `source` with the requested control constants replaced.

    Each replacement must find exactly one matching line; a missing or
    ambiguous constant raises `ValueError` instead of silently leaving the
    benchmark running the old value.
    """
    patched = source
    for name, value in (overrides or {}).items():
        if name not in SETTING_FIELDS:
            raise ValueError(f"unknown traced setting {name!r}")
        pattern = re.compile(rf"(?m)^(\s*{re.escape(name)}:\s*)[^,\n]+(,.*)$")
        patched, count = pattern.subn(rf"\g<1>{value}\g<2>", patched, count=1)
        if count != 1:
            raise ValueError(f"shot_controls.rs has no single {name!r} line to patch")
    if slow_pan_speed is not None:
        if not math.isfinite(slow_pan_speed):
            raise ValueError("the slow-pan speed must be finite")
        value = repr(float(slow_pan_speed))
        pattern = re.compile(
            r"(?m)^(\s*(?:pub(?:\([^)]*\))?\s+)?const\s+SLOW_PAN_RADIANS_PER_SECOND:\s*f32\s*=\s*)[^;]+(;.*)$"
        )
        patched, count = pattern.subn(rf"\g<1>{value}\g<2>", patched, count=1)
        if count != 1:
            raise ValueError(
                "shot_controls.rs has no single SLOW_PAN_RADIANS_PER_SECOND line to patch"
            )
    return patched
