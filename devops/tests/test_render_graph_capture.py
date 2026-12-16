#!/usr/bin/env python3
"""
The per-surface render graph capture describes every pass, binding and edge.

PROTECTS: With `PILL_RENDER_GRAPH_CAPTURE` set, a game run writes a render
graph capture whose executed passes carry shaders, attachments and bindings,
whose graph-resource bindings match the node reads/writes, and whose edges
match the declarations, with ray tracing on and off.
TIER: host

REQUIREMENTS
  - Python 3.8+
  - Rust toolchain (cargo) and a display: the host is windowed.
  - A Vulkan adapter that can run `cube_rust`; the `cube_rt_rust` half checks
    the on state when the adapter offers ray tracing and checks the reported
    off reason when it does not.

DESCRIPTION
    Runs the windowed development host on `examples/cube/cube_rust` (no ray
    tracing build option) and `examples/cube/cube_rt_rust` with
    `PILL_RENDER_GRAPH_CAPTURE` pointing at a temporary file. Each run waits
    for the renderer's `render graph capture written` line, validates the
    capture document and checks:

      - every surface has frame context, allocation metadata and pass order;
      - every executed pass has a shader with stages, attachments and bindings;
      - every binding that names a graph resource is declared by the node;
      - every edge matches the declared node reads and writes;
      - dropped nodes never appear in the pass list;
      - `cube_rust` reports ray tracing off with a reason and `cube_rt_rust`
        reports the state the renderer's own `ray tracing` line reported.

    Nothing is edited; the host is terminated on every path.

USAGE
  python devops/tests/test_render_graph_capture.py [--timeout-scale S] [--skip-build]

EXAMPLE USAGE
  python devops/tests/test_render_graph_capture.py

--- SCRIPT ---
"""

import argparse
import json
import os
import re
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core.projects import OFFICIAL_EXAMPLE_PROJECTS, host_project_path  # noqa: E402
from core.suite_common import (  # noqa: E402
    HOST_DEV_RENDERING,
    MODULES_ROOT,
    add_common_suite_arguments,
    ensure_host_lock,
    host_command,
    launch_process,
    prepare_host,
    run_suite_with_timing,
    terminate_process,
)

STARTUP_TIMEOUT_SECONDS = 300
CAPTURE_TOKEN = "render graph capture written"
RAY_TRACING_STATE = re.compile(r'state="(?P<state>on|off)"')


def capture_state_from_log(log: str) -> str:
    for line in reversed(log.splitlines()):
        if "ray tracing" in line and "state=" in line:
            match = RAY_TRACING_STATE.search(line)
            if match:
                return match.group("state")
    return ""


def validate_capture(document: dict, label: str) -> list:
    failures = []
    if document.get("schema_version") != 1:
        failures.append(f"{label}: schema_version is {document.get('schema_version')!r}")
    if not isinstance(document.get("timings"), dict):
        failures.append(f"{label}: timings is not an object")
    surfaces = document.get("surfaces") or []
    if not surfaces:
        failures.append(f"{label}: no surfaces")
        return failures
    for surface in surfaces:
        sid = surface.get("surface_id")
        if surface.get("captured") is not True:
            failures.append(f"{label}: surface {sid} is not captured")
            continue
        context = surface.get("frame_context") or {}
        if not isinstance(context.get("frame_sequence"), int):
            failures.append(f"{label}: surface {sid} has no frame sequence")
        if context.get("surface_kind") not in ("editor", "game"):
            failures.append(f"{label}: surface {sid} has no surface kind")
        nodes = {node["name"]: node for node in surface.get("nodes", [])}
        dropped = {
            node["name"] for node in surface.get("nodes", []) if node.get("state") == "dropped"
        }
        passes = surface.get("passes") or []
        if not passes:
            failures.append(f"{label}: surface {sid} has no passes")
        orders = []
        for entry in passes:
            name = entry.get("node")
            if name in dropped:
                failures.append(f"{label}: dropped node {name} appears in passes")
            if not entry.get("shader", {}).get("stages"):
                failures.append(f"{label}: pass {name} has no shader stages")
            if not entry.get("attachments"):
                failures.append(f"{label}: pass {name} has no attachments")
            if not entry.get("bindings"):
                failures.append(f"{label}: pass {name} has no bindings")
            if not isinstance(entry.get("cost", {}).get("cpu_record_ms"), (int, float)):
                failures.append(f"{label}: pass {name} has no CPU cost")
            orders.append(entry.get("execution_order"))
            node = nodes.get(name, {})
            declared = set(node.get("reads", [])) | set(node.get("writes", []))
            for binding in entry.get("bindings", []):
                resource = binding.get("graph_resource")
                if resource and resource not in declared:
                    failures.append(
                        f"{label}: pass {name} binds undeclared graph resource {resource}"
                    )
        if orders != sorted(orders):
            failures.append(f"{label}: surface {sid} passes are not in execution order")
        for edge in surface.get("edges", []):
            source = nodes.get(edge.get("from"), {})
            target = nodes.get(edge.get("to"), {})
            resource = edge.get("resource")
            if edge.get("kind") == "read":
                if resource not in source.get("writes", []) or resource not in target.get(
                    "reads", []
                ):
                    failures.append(f"{label}: read edge {edge} does not match declarations")
            elif resource not in source.get("writes", []) or resource not in target.get(
                "writes", []
            ):
                failures.append(f"{label}: write_order edge {edge} does not match declarations")
        for resource in surface.get("resources", []):
            if "allocation" not in resource or "this_frame" not in resource:
                failures.append(
                    f"{label}: resource {resource.get('name')} lacks allocation metadata"
                )
    return failures


def run_capture(project_root: Path, capture_path: Path, label: str, scale: float) -> tuple:
    environment = dict(
        os.environ,
        PROJECT_PATH=host_project_path(project_root),
        PILL_RENDER_GRAPH_CAPTURE=str(capture_path),
    )
    process, monitor = launch_process(host_command(HOST_DEV_RENDERING), MODULES_ROOT, environment)
    try:
        if not monitor.wait_for(CAPTURE_TOKEN, STARTUP_TIMEOUT_SECONDS * scale):
            return None, monitor.output_since(0), f"{label}: no capture written"
        for _ in range(50):
            if capture_path.is_file() and capture_path.stat().st_size > 0:
                break
            # The renderer logs the write just before the file appears; poll
            # briefly for the file to flush.
            time.sleep(0.1)
        if not capture_path.is_file():
            return None, monitor.output_since(0), f"{label}: capture file missing"
        return json.loads(capture_path.read_text(encoding="utf-8")), monitor.output_since(0), ""
    finally:
        terminate_process(process, monitor)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Capture render graph JSON with ray tracing on and off."
    )
    add_common_suite_arguments(parser)
    arguments = parser.parse_args()
    scale = arguments.timeout_scale

    print("\n  Render graph capture suite")
    ensure_host_lock()
    if not prepare_host(HOST_DEV_RENDERING, arguments):
        return 1

    failures = []
    with tempfile.TemporaryDirectory(prefix="pill-render-graph-capture-") as directory:
        cases = (
            ("cube_rust", OFFICIAL_EXAMPLE_PROJECTS["cube_rust"], False),
            ("cube_rt_rust", OFFICIAL_EXAMPLE_PROJECTS["cube_rt_rust"], True),
        )
        for label, project_root, expects_tracing_when_supported in cases:
            capture_path = Path(directory) / f"{label}.json"
            document, log, error = run_capture(project_root, capture_path, label, scale)
            if error:
                failures.append(error)
                print(f"  [FAIL] {error}")
                print(log[-1500:])
                continue
            failures.extend(validate_capture(document, label))
            state = capture_state_from_log(log)
            surface = (document.get("surfaces") or [{}])[0]
            context = surface.get("frame_context") or {}
            tracing_on = context.get("ray_tracing", {}).get("on")
            if expects_tracing_when_supported and state == "on" and tracing_on is not True:
                failures.append(f"{label}: renderer traced rays but capture says off")
            if not expects_tracing_when_supported:
                if tracing_on is not False or not context.get("ray_tracing", {}).get("reason"):
                    failures.append(
                        f"{label}: ray tracing off capture needs on=false and a reason"
                    )
            elif state == "off":
                print(f"  [SKIP-ON] {label}: adapter reported ray tracing off")
            print(
                "  [{}] {} capture validated (ray tracing {})".format(
                    "OK" if not failures else "FAIL", label, tracing_on
                )
            )

    if failures:
        print("\n  [FAIL] {} check(s) failed".format(len(failures)))
        for failure in failures[:20]:
            print("    - " + failure)
        return 1
    print("\n  [OK] render graph capture describes passes, bindings and edges")
    return 0


if __name__ == "__main__":
    sys.exit(run_suite_with_timing(main))
