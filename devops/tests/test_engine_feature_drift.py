#!/usr/bin/env python3
"""
Engine feature drift check: every build the development hosts run resolves the
engine dylibs' dependency trees exactly as the host does.

PROTECTS: Every build the host spawns resolves the same engine features as the host itself,
          and every `pill_core` feature pin still reaches the crate it pins.
TIER: static

REQUIREMENTS: Python 3.8+, cargo on PATH (runs `cargo tree --offline`).

DESCRIPTION
    `pill_core.dll` and `pill_engine_core.dll` are loaded once per process and
    imported by the host, every module and the project. The names they export
    hash the features their dependency tree resolved with, so a module whose
    build resolved one crate in that tree with a different feature set imports
    names the host's copy does not export, and fails to load with "procedure
    could not be found".

    For each host posture - one per key of `FRONTENDS` - this resolves each
    shared dylib's subtree for the host alone,
    then for every build a host spawns for a project: each extension's module
    build - the crate selected directly with the feature set its generated
    `host_module_<name>` wrapper would enable - the project's own build, and
    the project's startup batch, each plus the engine features
    `build_runner::host_engine_features` mirrors from the running host. Any
    crate whose features differ from the host's own resolution is reported.
    A posture is measured only against the dylibs named in its row; every
    posture today loads every shared dylib.

    What is measured comes from tracked sources only - the extension crates by
    their `extensions/<folder>/modules/{runtime,editor}` layout (or that layout
    inside a group folder, `extensions/<group>/<folder>/modules/...`), the
    editor's own modules by their `editor_frontend` tag under `editor/`, the
    projects from their `project_settings.yaml` and manifests - never from the
    generated
    `host_module_*` / `host_project_*` crates the host leaves behind, which are
    gitignored and pruned between runs. A fresh clone and a used checkout
    therefore measure the same builds, and the count is printed so a drop is
    visible.

    Every posture receives its engine features explicitly, exactly like the
    standalone builders. An editor host instead anchors its module builds to
    its own package, because only that package's graph reproduces the renderer
    and UI feature unions onto the engine dylibs; an anchored build ignores the
    engine features.

    Extensions are found by convention (every crate under an extension
    folder's `modules/runtime` or `modules/editor`, a group folder's children
    included, and every crate directly under `editor/` that tags an editor
    frontend); the projects are every example with both a
    `project_settings.yaml` and a `Cargo.toml`.

    Each distinct selection is resolved once, with a single `cargo tree` call
    naming every shared dylib as a root and the deduplicated output read as a
    graph; resolutions run in parallel on a small worker pool.

USAGE
  python devops/tests/test_engine_feature_drift.py [--verbose]
    --verbose  list the builds behind each reported difference, and say what
               each feature pin is declared for

EXAMPLE USAGE
  python devops/tests/test_engine_feature_drift.py

  Exit status: 0 when no build drifts, 1 when one does, 2 when cargo tree fails.

--- SCRIPT ---
"""

import os
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# Standalone-runnable: put `devops/` on `sys.path` before reaching `core`.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core import project_settings  # noqa: E402
from core.workspace_graph import Crate, example_projects  # noqa: E402

REPOSITORY = Path(__file__).resolve().parents[2]
MODULES = REPOSITORY / "modules"

# The shared engine libraries whose subtrees must resolve identically in every
# posture: the engine's, and the plain draw data the UI library and the
# renderer contract share.
#
# `pill_project_ui` is deliberately absent: projects that draw their own egui link
# it, modules and the renderer do not, so comparing it against a posture that
# never loads it reports drift nothing can act on - the same reason the
# editor's dylibs are compared per editor family below rather than here.
ENGINE_DYLIBS = (
    "pill_core",
    "pill_engine_core",
    "pill_ui_frame",
)

# The egui editor's shared dylibs: the egui boundary and its model, and the
# theme pipeline's plain data it links. Only the postures that load
# egui editor parts resolve them.
EGUI_EDITOR_DYLIBS = (
    "pill_editor_core",
    "pill_ui_theme",
)

# A posture is measured only against the dylibs it loads: the standalone
# postures resolve the engine dylibs alone, and the editor adds its own parts.
ALL_DYLIBS = ENGINE_DYLIBS + EGUI_EDITOR_DYLIBS

# The host postures module and project builds run under: the host's own cargo
# selection, the engine features `build_runner::host_engine_features`
# mirrors from a game host (the engine-affecting features `pill_development_host`
# declares: `development`, the profiling levels `profiling`, `profiling-tracy`,
# `profiling-fine` and `profiling-tracy-verify`, `dev-logs`), and the cargo
# anchor a posture appends to every spawned build
# (`build_runner::apply_cargo_host_overrides`). The editor host anchors its
# module builds to `pill_editor` with whichever of the posture features that
# package declares - today the profiling levels, when the running binary was
# built with one; an anchored build ignores the engine features.
FRONTENDS = {
    "headless": (
        ["--package", "pill_standalone"],
        ["pill_engine/development"],
        None,
        ALL_DYLIBS,
    ),
    "headless reload-only": (
        ["--package", "pill_standalone", "--no-default-features", "--features", "development"],
        ["pill_engine/development"],
        None,
        ALL_DYLIBS,
    ),
    "windowed": (
        ["--package", "pill_standalone", "--features", "pill_standalone/rendering"],
        ["pill_engine/development"],
        None,
        ALL_DYLIBS,
    ),
    "windowed profiling-tracy-verify": (
        [
            "--package",
            "pill_standalone",
            "--features",
            "pill_standalone/rendering,pill_standalone/profiling-tracy-verify",
        ],
        [
            "pill_engine/development",
            "pill_engine/profiling",
            "pill_engine/profiling-tracy",
            "pill_engine/profiling-tracy-verify",
        ],
        None,
        ALL_DYLIBS,
    ),
    "editor": (
        ["--package", "pill_editor"],
        [],
        ("pill_editor", ()),
        # The editor loads every shared dylib, including its own parts.
        ALL_DYLIBS,
    ),
    # The editor built with scope recording on, which is also the posture its
    # module and project builds inherit from the anchor: every spawned build
    # names the same features the running binary was built with.
    "editor profiling": (
        ["--package", "pill_editor", "--features", "pill_editor/profiling"],
        [],
        ("pill_editor", ("profiling",)),
        ALL_DYLIBS,
    ),
    "editor profiling-tracy": (
        ["--package", "pill_editor", "--features", "pill_editor/profiling-tracy"],
        [],
        ("pill_editor", ("profiling", "profiling-tracy")),
        ALL_DYLIBS,
    ),
    "editor profiling-fine": (
        ["--package", "pill_editor", "--features", "pill_editor/profiling-fine"],
        [],
        ("pill_editor", ("profiling", "profiling-fine")),
        ALL_DYLIBS,
    ),
    "editor profiling-tracy-verify": (
        [
            "--package",
            "pill_editor",
            "--features",
            "pill_editor/profiling-tracy-verify",
        ],
        [],
        ("pill_editor", ("profiling", "profiling-tracy", "profiling-tracy-verify")),
        ALL_DYLIBS,
    ),
    # The editor built with egui's own callstack for the editor UI debugger.
    # It changes egui's features, so its module builds have to resolve the
    # same tree; the anchor carries the feature to them.
    "editor ui debugger": (
        [
            "--package",
            "pill_editor",
            "--features",
            "pill_editor/editor_ui_debugger_callstack",
        ],
        [],
        ("pill_editor", ("editor_ui_debugger_callstack",)),
        ALL_DYLIBS,
    ),
    # The development host built with Tracy verification on: this measures the
    # explicit feature path forwarding `pill_engine/profiling-tracy-verify`
    # against the engine libraries the host itself loads.
    "development host profiling-tracy-verify": (
        [
            "--package",
            "pill_development_host",
            "--features",
            "pill_development_host/profiling-tracy-verify",
        ],
        [
            "pill_engine/development",
            "pill_engine/profiling",
            "pill_engine/profiling-tracy",
            "pill_engine/profiling-tracy-verify",
        ],
        None,
        ("pill_core", "pill_engine_core"),
    ),
}

# One `cargo tree --prefix depth -f "{p}|{f}"` line: depth, package, features.
# A repeated package's deduplicated line ends its features with ` (*)`.
TREE_LINE = re.compile(r"^(\d+)(\S+ v\S+)(?: \([^)]*\))?(?: \(\*\))?\|(.*)$")

# The `cargo tree` resolutions kept in flight at once: each is a separate
# cargo process, and more workers than this queue on cargo's package cache lock.
TREE_WORKERS = 12

# The crates `pill_core` names only to pin their features; its manifest says
# "None of these crates is used directly". `glam` is not here because the crate
# uses it. A pin only stabilizes a symbol hash for a crate that is in the
# dylib's target-side tree by some other path - one that is not is compile cost
# and nothing else, which is how four of these outlived their reason.
PILL_CORE_PINS = (
    "ahash",
    "approx",
    "bytemuck",
    "crossbeam-utils",
    "either",
    "libm",
    "memchr",
    "num-traits",
    "serde_core",
    "smallvec",
)

PILL_CORE_MANIFEST = MODULES / "engine" / "pill_core" / "Cargo.toml"

# The postures the pins are measured in: the editor, whose stack unions the
# most features onto the dylibs, and `pill_core` with every feature on.
PIN_POSTURES = (
    ("editor", ["-p", "pill_editor"]),
    ("all features", ["-p", "pill_core", "--all-features"]),
)

# One `cargo tree --prefix depth -f "{p}"` line: depth, then the package, which
# carries a local path for a workspace crate and `(proc-macro)` for one of
# those.
PIN_TREE_LINE = re.compile(r"^(\d+)(\S+ v\S+)(?: \([^)]*\))?(?: \(\*\))?$")


class TreeError(Exception):
    """A `cargo tree` invocation that failed."""


# Resolves `selection` with every name in `dylibs` added as a root; returns
# {dylib: {package: features}} for each dylib's own subtree, the dylib included.
#
# The deduplicated output is read as a graph: cargo prints every package's
# features on each occurrence, including the `(*)` lines that leave its
# children out, and prints those children at its first occurrence, so walking
# the edges from each dylib root rebuilds the same subtree at a fraction of the
# output size and process cost of a `--no-dedupe` call per dylib.
def resolve_dylib_trees(dylibs, selection):
    dylib_arguments = []
    for dylib in dylibs:
        dylib_arguments += ["--package", dylib]
    completed = subprocess.run(
        ["cargo", "tree", "--offline", "-e", "normal", "--prefix", "depth", "-f", "{p}|{f}",
         *dylib_arguments, *selection],
        cwd=str(MODULES), capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if completed.returncode != 0:
        raise TreeError(f"cargo tree failed for {', '.join(dylibs)} with {selection}:\n{completed.stderr[-800:]}")
    edges, features, roots = {}, {}, {}
    ancestry = []
    for line in completed.stdout.splitlines():
        match = TREE_LINE.match(line.strip())
        if not match:
            continue
        depth, package, feature_text = int(match.group(1)), match.group(2), match.group(3)
        if feature_text.endswith(" (*)"):
            feature_text = feature_text[:-4]
        ancestry = ancestry[:depth]
        if depth == 0:
            roots[crate_name(package)] = package
        elif ancestry:
            edges.setdefault(ancestry[-1], set()).add(package)
        ancestry.append(package)
        features.setdefault(package, set()).update(feature for feature in feature_text.split(",") if feature)
    return {
        dylib: collect_reachable_subtree(roots.get(dylib), edges, features)
        for dylib in dylibs
    }


# Collects the packages reachable from `root_package` through the dependency
# `edges`, with their resolved `features`: one dylib's subtree, root included.
def collect_reachable_subtree(root_package, edges, features):
    if root_package is None:
        return {}
    packages = {}
    pending = [root_package]
    while pending:
        package = pending.pop()
        if package in packages:
            continue
        packages[package] = features.get(package, set())
        pending.extend(edges.get(package, ()))
    return packages


# The dependency names `pill_core`'s manifest declares, so a pin the manifest
# dropped cannot stay in `PILL_CORE_PINS` and quietly pass.
def declared_dependencies():
    names = set()
    for line in PILL_CORE_MANIFEST.read_text(encoding="utf-8").splitlines():
        match = re.match(r"^([A-Za-z0-9_-]+)\s*=", line)
        if match:
            names.add(match.group(1))
    return names


# One posture's whole graph as (edges, roots, pill_core packages, proc-macro
# packages), read from a single `cargo tree` without deduplication so every
# path is visible.
def posture_graph(selection):
    completed = subprocess.run(
        ["cargo", "tree", "--offline", "--no-dedupe", "-e", "normal", "--prefix", "depth", "-f", "{p}", *selection],
        cwd=str(MODULES), capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if completed.returncode != 0:
        raise TreeError(f"cargo tree failed for {selection}:\n{completed.stderr[-800:]}")
    edges, roots, proc_macros, stack = {}, [], set(), []
    packages = set()
    for line in completed.stdout.splitlines():
        match = PIN_TREE_LINE.match(line.strip())
        if not match:
            continue
        depth, package = int(match.group(1)), match.group(2)
        if " (proc-macro)" in line:
            proc_macros.add(package)
        stack = stack[:depth]
        packages.add(package)
        if depth == 0:
            roots.append(package)
        elif stack:
            edges.setdefault(stack[-1], set()).add(package)
        stack.append(package)
    if not roots or not packages:
        raise TreeError(f"cargo tree printed no root for {selection}")
    pill_core_packages = {package for package in packages if crate_name(package) == "pill_core"}
    if not pill_core_packages:
        raise TreeError(f"cargo tree printed no pill_core for {selection}")
    return edges, roots, pill_core_packages, proc_macros


# The pins a posture still reaches, as {pin: [crate names from the tree root]}.
# The walk skips the edge `pill_core` draws to a pin - that edge is the pin
# itself, so a pin earns its place only when some other crate in the same
# build asks for that crate - and stops at a proc macro's subtree, which
# builds for the host, not the target.
def reached_pins(edges, roots, pill_core_packages, proc_macros):
    reached, seen = {}, set(roots)
    frontier = [(root, [crate_name(root)]) for root in roots]
    while frontier:
        package, path = frontier.pop(0)
        if package in proc_macros:
            continue
        for child in sorted(edges.get(package, ())):
            name = crate_name(child)
            if package in pill_core_packages and name in PILL_CORE_PINS:
                continue
            if child in seen:
                continue
            seen.add(child)
            child_path = path + [name]
            if name in PILL_CORE_PINS and name not in reached:
                reached[name] = child_path
            frontier.append((child, child_path))
    return reached


# The package line's crate name, without its version or path.
def crate_name(package):
    return package.split(" ")[0]


# The pins of `pill_core` and the crate path that still needs each, measured in
# every posture `PIN_POSTURES` names. Returns (live, dead, undeclared), where
# `live` maps a pin to (posture, path) and `dead` lists the pins no posture
# reaches.
def pin_report():
    live, reached_anywhere = {}, set()
    for posture, selection in PIN_POSTURES:
        for pin, path in reached_pins(*posture_graph(selection)).items():
            reached_anywhere.add(pin)
            live.setdefault(pin, (posture, path))
    declared = declared_dependencies()
    dead = [pin for pin in PILL_CORE_PINS if pin not in reached_anywhere]
    undeclared = [pin for pin in PILL_CORE_PINS if pin not in declared]
    return live, dead, undeclared


# Every crate built as a loadable module, as {package: manifest}: the crates
# under each extension folder's `modules/runtime` (a renderer split across
# crates, the master's and the software renderer's both, sits one level deeper)
# and its `modules/editor`, and, in a group folder, the same layout one level
# further down, and the editor's own modules - the crates directly under
# `editor/` that tag an editor frontend, the shell among them.
def module_manifests():
    manifests = [
        *MODULES.glob("extensions/*/modules/runtime/Cargo.toml"),
        *MODULES.glob("extensions/*/modules/runtime/*/Cargo.toml"),
        *MODULES.glob("extensions/*/modules/editor/Cargo.toml"),
        *MODULES.glob("extensions/*/*/modules/runtime/Cargo.toml"),
        *MODULES.glob("extensions/*/*/modules/runtime/*/Cargo.toml"),
        *MODULES.glob("extensions/*/*/modules/editor/Cargo.toml"),
        *(
            manifest
            for manifest in MODULES.glob("editor/*/Cargo.toml")
            if "editor_frontend" in Crate(manifest).manifest.get("package", {})
            .get("metadata", {})
            .get("pill", {})
        ),
    ]
    return {Crate(manifest).name: manifest for manifest in sorted(manifests)}


# The names of every extension crate, in name order.
def module_names():
    return sorted(module_manifests())


# The extension's manifest, read through the shared reader.
def module_crate(name):
    return Crate(module_manifests()[name])


# The feature names an extension declares, minus the `default` key: the set a
# generated wrapper enables on its dependency edge. The wrapper file is never
# read - only what it would carry.
def wrapper_features(name):
    return [feature for feature in module_crate(name).declared_features() if feature != "default"]


# Every Rust example project the host can run, in directory order: an example
# with a settings file and a manifest. A managed project (a `.csproj`) has the
# settings but no manifest, and no cargo build to measure.
def rust_projects():
    return [
        crate
        for crate in example_projects(REPOSITORY)
        if (crate.directory / "project_settings.yaml").is_file()
    ]


# The modules a project's settings declare, in order.
def project_modules(crate):
    return list(project_settings.modules(crate.directory))


# The engine-feature flags a spawned build carries.
def engine_selection(engine_features):
    return ["--features", ",".join(engine_features)] if engine_features else []


# The extra `--package`/`--features` a posture appends to every build when it
# keeps a cargo anchor (`build_runner::apply_cargo_host_overrides`), without
# its defaults and with the features the running host was built with. One
# helper, so the build shapes below cannot drift apart on it. A posture whose
# anchor tuple names no features (the unprofiled editor) emits no `--features`
# at all.
def anchor_selection(anchor):
    if not anchor:
        return []
    anchor_package, anchor_features = anchor
    selection = ["--package", anchor_package, "--no-default-features"]
    if anchor_features:
        selection += [
            "--features",
            ",".join(f"{anchor_package}/{feature}" for feature in anchor_features),
        ]
    return selection


# Whether a crate's build resolves the engine facade. Every loaded module and
# the data, core and shader crates do; a plain library with no engine edge
# that sits in a folder the module list above globs would not.
def links_engine(name):
    return any(dependency.package == "pill_engine" for dependency in module_crate(name).linked())


# The module build of `name`: the crate selected directly, with the features
# its generated wrapper would enable and the engine features the host passes.
# Measured through the crate, not the wrapper: the wrapper is gitignored and
# exists only after the host's first start, the two resolve the same graph, and
# only this shape exists on every checkout.
def module_selection(name, engine_features, anchor):
    features = [f"{name}/{feature}" for feature in wrapper_features(name)]
    features += engine_features
    selection = ["--package", name]
    if features:
        selection += ["--features", ",".join(features)]
    return selection + anchor_selection(anchor)


# The project build as the host runs it: `cargo build --package
# host_project_<package>`. The member's own resolution is taken from the
# example's manifest - the crates under `modules/extensions/` it names
# directly, each with the features it asks of them - which is the same graph
# the generated member carries, minus the member package itself, and with the
# manifest's per-edge `default-features = false` not applied: no module
# declares defaults today, so the two agree; a module that gains them would
# surface here as drift, which is what this guard exists to report.
def project_selection(crate, engine_features, anchor):
    selection = []
    features = []
    for key, value in crate.manifest.get("dependencies", {}).items():
        if not isinstance(value, dict) or "modules/extensions/" not in value.get("path", ""):
            continue
        selection += ["--package", key]
        features += [f"{key}/{feature}" for feature in value.get("features", [])]
    features += engine_features
    if features:
        selection += ["--features", ",".join(features)]
    return selection + anchor_selection(anchor)


# The builds a host running `frontend` spawns, as {label: cargo selection}.
#
# Every one is derived from tracked sources: the extension crates by the
# `extensions/<folder>/<crate>` convention, the projects and their startup
# batches from the project settings. Nothing reads a generated `host_module_*`
# / `host_project_*` crate, so a fresh clone measures exactly what a used
# checkout measures.
#
# The startup batch invocation selects, in one cargo call, every module the
# host will load plus the project member (see `build_runner::build_extension_batch`),
# so its incremental content over the per-module builds is the feature
# unification across that whole selection. Measured per project, from its
# settings, as the union of that project's modules; the member's own graph is
# the project build above.
def spawned_builds(frontend):
    _, engine_features, anchor, _ = FRONTENDS[frontend]
    builds = {}
    for module in module_names():
        # A module whose build resolves no engine crate has no engine graph to
        # drift: comparing it against a reference that carries the host's engine
        # features would report those features leaving a tree that never had
        # them, so such a build is not measured.
        if not links_engine(module):
            continue
        builds[f"module {module}"] = module_selection(module, engine_features, anchor)
    for crate in rust_projects():
        selection = project_selection(crate, engine_features, anchor)
        # A project that names no extension crate selects no package of its own:
        # it is not a workspace member, and the engine features alone are a
        # `pill_engine/...` spec cargo cannot resolve against a dylib that has no
        # dependency on the facade. Such a project spawns no module build, so
        # there is no graph to compare.
        if "--package" in selection:
            builds[f"project {crate.directory.name}"] = selection
        modules = project_modules(crate)
        if modules:
            selection = []
            features = []
            for module in modules:
                selection += ["--package", module]
                features += [f"{module}/{feature}" for feature in wrapper_features(module)]
            features += engine_features
            if features:
                selection += ["--features", ",".join(features)]
            builds[f"batch {crate.directory.name}"] = selection + anchor_selection(anchor)
    return builds


# Every distinct (dylibs, selection) pair the postures resolve, with the builds
# each posture spawns. The explicit-feature postures spawn identical builds,
# so their pairs collapse into one request.
def collect_tree_requests():
    builds_by_frontend = {}
    tree_requests = {}
    for frontend, (selection, _, _, dylibs) in FRONTENDS.items():
        builds = spawned_builds(frontend)
        builds_by_frontend[frontend] = builds
        for build_selection in [selection, *builds.values()]:
            request_key = (tuple(dylibs), tuple(build_selection))
            tree_requests.setdefault(request_key, (dylibs, build_selection))
    return builds_by_frontend, tree_requests


# The differences between a build's subtree and the frontend's own, as
# {package: description}.
def differences(reference, measured):
    found = {}
    for package in sorted(set(reference) | set(measured)):
        if package not in reference:
            found[package] = "joins the tree"
        elif package not in measured:
            found[package] = "leaves the tree"
        elif reference[package] != measured[package]:
            gained = sorted(measured[package] - reference[package])
            lost = sorted(reference[package] - measured[package])
            parts = ([f"+{', +'.join(gained)}"] if gained else []) + ([f"-{', -'.join(lost)}"] if lost else [])
            found[package] = " ".join(parts)
    return found


# The packages `build_runner::is_editor_anchor` treats as an editor anchor.
# Read from the Rust source, so a posture anchored to a package the host does
# not recognise fails here instead of measuring a shape the host never builds.
def editor_anchor_packages():
    source = (
        MODULES / "hosting" / "pill_development_host" / "src" / "build_runner.rs"
    ).read_text(encoding="utf-8")
    match = re.search(
        r"fn is_editor_anchor\([^)]*\)[^{]*\{(.*?)\}", source, re.DOTALL
    )
    if match is None:
        raise TreeError("is_editor_anchor is gone from build_runner.rs")
    return set(re.findall(r'"([\w-]+)"', match.group(1)))


def main():
    verbose = "--verbose" in sys.argv
    anchor_packages = editor_anchor_packages()
    for frontend, (_, _, anchor, _) in FRONTENDS.items():
        if anchor and anchor[0] not in anchor_packages:
            print(
                f"error: {frontend} anchors to {anchor[0]}, which "
                "build_runner::is_editor_anchor does not recognise",
                file=sys.stderr,
            )
            return 2
    drift = {}
    measured_count = 0
    builds_by_frontend, tree_requests = collect_tree_requests()
    resolved_trees = {}
    try:
        worker_count = min(TREE_WORKERS, os.cpu_count() or 1)
        with ThreadPoolExecutor(max_workers=worker_count) as pool:
            submitted_trees = {
                request_key: pool.submit(resolve_dylib_trees, request_dylibs, request_selection)
                for request_key, (request_dylibs, request_selection) in tree_requests.items()
            }
            try:
                for resolved_key, submitted_tree in submitted_trees.items():
                    resolved_trees[resolved_key] = submitted_tree.result()
            except TreeError:
                for pending_tree in submitted_trees.values():
                    pending_tree.cancel()
                raise
        for posture, (host_selection, _, _, dylibs) in FRONTENDS.items():
            reference_trees = resolved_trees[(tuple(dylibs), tuple(host_selection))]
            for dylib in dylibs:
                for label, build in builds_by_frontend[posture].items():
                    measured_count += 1
                    measured_trees = resolved_trees[(tuple(dylibs), tuple(build))]
                    for package, description in differences(reference_trees[dylib], measured_trees[dylib]).items():
                        drift.setdefault((dylib, package, description), []).append(f"{label} ({posture})")
        live_pins, dead_pins, undeclared_pins = pin_report()
    except TreeError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    print(f"modules: {', '.join(module_names())}")
    print(f"projects: {', '.join(crate.directory.name for crate in rust_projects()) or 'none'}")
    print(f"builds measured: {measured_count}")
    if verbose:
        for frontend, (_, _, anchor, _) in FRONTENDS.items():
            if anchor:
                print(f"  anchor {frontend}: {' '.join(anchor_selection(anchor))}")
    for (dylib, package, description), builds in sorted(drift.items()):
        print(f"  FAIL  {dylib}: {package} {description} ({len(builds)} build(s))")
        if verbose:
            print(f"        from: {', '.join(builds)}")
    for pin, (posture, path) in sorted(live_pins.items()):
        print(f"  pin   {pin}: {' -> '.join(path)} ({posture})")
        if verbose:
            print(f"        declared for its features alone; reached through the path above")
    for pin in dead_pins:
        print(f"  FAIL  pin {pin} reaches nothing in {' or '.join(posture for posture, _ in PIN_POSTURES)}")
    for pin in undeclared_pins:
        print(f"  FAIL  pin {pin} is not a dependency of {PILL_CORE_MANIFEST.relative_to(REPOSITORY)}")
    if drift or dead_pins or undeclared_pins:
        return 1
    print(f"  PASS  {', '.join(ALL_DYLIBS)} resolve identically in every spawned build")
    print(f"  PASS  all {len(PILL_CORE_PINS)} pill_core pins still reach their crate")
    return 0


if __name__ == "__main__":
    sys.exit(main())
