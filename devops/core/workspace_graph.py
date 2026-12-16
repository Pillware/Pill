"""
One reader for the Cargo manifests the architecture guards check.

REQUIREMENTS
  - Python 3.11+ (`tomllib`)

DESCRIPTION
    Three guards used to carry their own manifest reader: the engine-layout
    guard resolved path dependencies by hand, the renderer-boundary guard
    expanded the workspace member globs itself, and the feature-drift guard
    read module manifests with a regex. One reader means one place that gets
    renamed packages, `[target.'cfg(...)'.*]` tables and workspace globs
    right.

    Used by:
      * `devops/tests/test_engine_layout.py`
      * `devops/tests/test_renderer_boundaries.py`
      * `devops/tests/test_engine_feature_drift.py`

    Everything here answers questions about the repository's manifests. None
    of the rule sets live here: each guard keeps its own constants and
    checks, and reads them through these primitives.

USAGE
  from core.workspace_graph import Crate, example_projects, workspace_members

  crate = Crate(MODULES / "engine" / "pill_core" / "Cargo.toml")
  for dependency in crate.linked():
      print(dependency.package, dependency.kind, dependency.directory)

--- SCRIPT ---
"""

import tomllib
from pathlib import Path
from typing import Dict, List, NamedTuple, Optional

from .paths import REPOSITORY_ROOT
from .projects import (
    BENCHMARK_PROJECTS,
    EXAMPLES_RELATIVE_PATH,
    OFFICIAL_EXAMPLE_PROJECTS,
    TEST_PROJECT_NAMES,
    TEST_PROJECTS_ROOT,
    extension_folders,
)

# The manifest names and metadata tags the manifest readers know.
PROJECT_MANIFEST_FILE_NAME = "Cargo.toml"
EXTENSION_DIRECTORY = Path("modules") / "extensions"
# The folders inside an extension folder and inside its `modules/` folder.
EXTENSION_MODULES_DIRECTORY = "modules"
EXTENSION_RUNTIME_DIRECTORY = "runtime"
EXTENSION_EDITOR_DIRECTORY = "editor"
# The editor's own modules: crates directly under this directory tagged for a
# frontend, and the host's generated wrappers beside them.
EDITOR_DIRECTORY = Path("modules") / "editor"
EDITOR_GENERATED_DIRECTORY_NAME = "generated"
# The manifest keys under `[package.metadata.pill]`: the data crate a renderer
# draws with, the target (`cfg(...)` predicate) a renderer serves, and the
# crate holding a renderer's shader sources.
RENDERER_DATA_TAG = "renderer_data"
RENDERER_TARGET_TAG = "renderer_target"
SHADER_CRATE_TAG = "shader_crate"


class ManifestError(Exception):
    """A manifest that could not be read or parsed."""


# Reads one Cargo.toml into a dictionary.
def read_manifest(path: Path) -> dict:
    try:
        return tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ManifestError(f"{path}: {error}") from error


class Dependency(NamedTuple):
    """One dependency edge of a crate.

    `key` is the name the manifest writes, `package` the package it actually
    names (they differ when a renamed dependency is declared), and `kind` is
    "normal", "dev" or "build". `directory` is the resolved directory of a
    path dependency and `None` for a registry or git one.
    """

    key: str
    package: str
    kind: str
    directory: Optional[Path]


class Crate:
    """One crate manifest: its package name, directory and dependency edges.

    The name falls back to the directory name for a manifest without a
    `[package]` table, which is how a glob member that is not a crate (the
    workspace anchors) still reads as something recognisable.
    """

    def __init__(self, manifest_path: Path):
        self.manifest_path = manifest_path
        self.directory = manifest_path.parent
        self.manifest = read_manifest(manifest_path)
        self.name = self.manifest.get("package", {}).get("name", self.directory.name)

    # Every dependency edge, from `[dependencies]`, `[dev-dependencies]`,
    # `[build-dependencies]` and their `[target.<cfg>.*]` forms. Path
    # dependencies are resolved against this manifest's directory.
    def dependencies(self) -> List[Dependency]:
        tables = [self.manifest]
        for target in self.manifest.get("target", {}).values():
            tables.append(target)
        found = []
        for table in tables:
            for section, kind in (
                ("dependencies", "normal"),
                ("dev-dependencies", "dev"),
                ("build-dependencies", "build"),
            ):
                for key, value in table.get(section, {}).items():
                    if isinstance(value, dict):
                        package = value.get("package", key)
                        path = value.get("path")
                        directory = (self.directory / path).resolve() if path else None
                    else:
                        package, directory = key, None
                    found.append(Dependency(key, package, kind, directory))
        return found

    # The edges a build links into the crate itself: normal and build
    # dependencies. Dev-dependencies are left out, they build tests and never
    # the library.
    def linked(self) -> List[Dependency]:
        return [dependency for dependency in self.dependencies() if dependency.kind != "dev"]

    # The crate's own feature names, in declaration order, `default` included.
    def declared_features(self) -> List[str]:
        return list(self.manifest.get("features", {}))

    # One string tag from `[package.metadata.pill]`, or None when the manifest
    # carries no such tag or the tag is not a string.
    def pill_tag(self, key: str):
        pill_metadata = self.manifest.get("package", {}).get("metadata", {}).get("pill", {})
        tag = pill_metadata.get(key)
        return tag if isinstance(tag, str) else None


# The workspace members under `modules/`, expanding glob members as cargo does
# and skipping directories under an `exclude`d path.
#
# An explicitly listed member is kept even when an `exclude` covers a folder
# above it; cargo does the same, and the master renderer's layout relies on it:
# `extensions/rendering/pill_rendering_core/modules/runtime` is excluded so the
# `extensions/*/modules/*` glob does not take it for a crate, while its `data`
# and `gpu` crates are listed as members.
def workspace_members(modules: Path) -> List[Crate]:
    workspace = read_manifest(modules / "Cargo.toml")["workspace"]
    excluded = [(modules / path).resolve() for path in workspace.get("exclude", [])]
    members = []
    seen = set()
    for member in workspace.get("members", []):
        is_glob = any(character in member for character in "*?[")
        directories = sorted(modules.glob(member)) if is_glob else [modules / member]
        for directory in directories:
            manifest = directory / "Cargo.toml"
            resolved = directory.resolve()
            if is_glob and any(resolved == path or path in resolved.parents for path in excluded):
                continue
            if not manifest.is_file() or resolved in seen:
                continue
            seen.add(resolved)
            members.append(Crate(manifest))
    return members


# The package name `directory/Cargo.toml` declares, or None when the directory
# holds no readable manifest or the manifest declares no package.
def declared_package_name(directory: Path):
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    package_name = manifest.get("package", {}).get("name")
    return package_name if isinstance(package_name, str) else None


# One string tag from `directory/Cargo.toml`'s `[package.metadata.pill]`, or
# None when the directory holds no readable manifest, carries no tag, or the
# tag is not a string.
def declared_pill_tag(directory: Path, key: str):
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    pill_metadata = manifest.get("package", {}).get("metadata", {}).get("pill", {})
    tag = pill_metadata.get(key)
    return tag if isinstance(tag, str) else None


# The editor frontend `directory/Cargo.toml` tags itself for
# (`editor_frontend` under `[package.metadata.pill]`), or None.
def declared_editor_frontend(directory: Path):
    return declared_pill_tag(directory, "editor_frontend")


# The data crate `directory/Cargo.toml` names through `renderer_data` under
# `[package.metadata.pill]`, or None.
def declared_renderer_data(directory: Path):
    return declared_pill_tag(directory, RENDERER_DATA_TAG)


# The crate `directory/Cargo.toml` names through `shader_crate` under
# `[package.metadata.pill]`, or None.
def declared_shader_crate(directory: Path):
    return declared_pill_tag(directory, SHADER_CRATE_TAG)


# The predicate inside a `cfg(...)` expression, or "" when the text is not one.
# `renderer_target` values must be predicates: the remaining targets are
# `not(any(...))` over these, so the wrapper has to come off.
def cfg_predicate(cfg_expression: str) -> str:
    text = cfg_expression.strip()
    if text.startswith("cfg(") and text.endswith(")"):
        return text[len("cfg(") : -1].strip()
    return ""


# The target `directory/Cargo.toml` tags a renderer as serving through
# `renderer_target` under `[package.metadata.pill]`, or None when it carries
# no tag or the tag is not a cfg predicate.
def declared_renderer_target(directory: Path):
    renderer_target = declared_pill_tag(directory, RENDERER_TARGET_TAG)
    if not isinstance(renderer_target, str) or not cfg_predicate(renderer_target):
        return None
    return renderer_target


# Yields every extension crate directory, the way the host's index finds them:
# `modules/runtime` (or one crate per child of it, for a renderer split across
# crates) and `modules/editor` inside every extension folder, a group folder's
# children included.
def extension_crate_directories(root: Path):
    extensions_root = root / EXTENSION_DIRECTORY
    if not extensions_root.is_dir():
        return
    for folder in extension_folders(extensions_root):
        modules_directory = folder / EXTENSION_MODULES_DIRECTORY
        runtime_directory = modules_directory / EXTENSION_RUNTIME_DIRECTORY
        if declared_package_name(runtime_directory) is not None:
            yield runtime_directory
        elif runtime_directory.is_dir():
            for crate_directory in sorted(runtime_directory.iterdir()):
                if crate_directory.is_dir() and declared_package_name(crate_directory) is not None:
                    yield crate_directory
        editor_directory = modules_directory / EXTENSION_EDITOR_DIRECTORY
        if declared_package_name(editor_directory) is not None:
            yield editor_directory


# Yields the directory of every editor module, in directory name order: each
# crate directly under `modules/editor/` whose manifest tags `editor_frontend`
# (any frontend when it is None). The executables and the shared core carry no
# tag, and the host's `generated/` wrappers are never searched.
def editor_module_directories(root: Path, editor_frontend=None):
    editor_root = root / EDITOR_DIRECTORY
    if not editor_root.is_dir():
        return
    for directory in sorted(editor_root.iterdir()):
        if not directory.is_dir() or directory.name == EDITOR_GENERATED_DIRECTORY_NAME:
            continue
        if declared_package_name(directory) is None:
            continue
        frontend_tag = declared_editor_frontend(directory)
        if frontend_tag is None:
            continue
        if editor_frontend is None or frontend_tag == editor_frontend:
            yield directory


# Finds the directory of the module crate whose manifest declares
# `crate_name`: an extension crate, the way the host's `find_extension_crate`
# does, or one of the editor's own modules. Falls back to the conventional
# `modules/extensions/<crate>/modules/runtime` when no folder holds the crate,
# so a missing crate is reported as missing.
def module_crate_directory(root: Path, crate_name: str) -> Path:
    conventional_directory = (
        root
        / EXTENSION_DIRECTORY
        / crate_name
        / EXTENSION_MODULES_DIRECTORY
        / EXTENSION_RUNTIME_DIRECTORY
    )
    for crate_directory in extension_crate_directories(root):
        if declared_package_name(crate_directory) == crate_name:
            return crate_directory
    for crate_directory in editor_module_directories(root):
        if declared_package_name(crate_directory) == crate_name:
            return crate_directory
    return conventional_directory


# The example, test and benchmark projects: every `<examples>/*/Cargo.toml` in
# the local checkout, every official project the catalog names, every test
# project under `devops/tests/projects` and every benchmark project under
# `devops/benchmarks/projects`. A project without a manifest is a
# managed-language one and has no cargo tree to measure.
#
# The local checkout uses both layouts: a project directory, and a group
# directory holding one Rust and one C# project (as `pills_awakens` does), so
# the manifest glob reaches one level deeper than the folder itself.
def example_projects(repository: Path) -> List[Crate]:
    examples = repository / EXAMPLES_RELATIVE_PATH
    manifests = sorted(
        set(examples.glob("*/Cargo.toml")) | set(examples.glob("*/*/Cargo.toml"))
    )
    # The catalog's paths are re-rooted under `repository` and then checked
    # there, not on the real checkout: a tree that carries only what it was
    # generated with - the renderer-boundary suite's self test builds one - has
    # neither the official examples nor the test projects, and a path a tree does not
    # hold is not one of its projects.
    catalog = (
        [path.relative_to(REPOSITORY_ROOT) for path in OFFICIAL_EXAMPLE_PROJECTS.values()]
        + [TEST_PROJECTS_ROOT.relative_to(REPOSITORY_ROOT) / name for name in TEST_PROJECT_NAMES]
        + [path.relative_to(REPOSITORY_ROOT) for path in BENCHMARK_PROJECTS.values()]
    )
    manifests.extend(
        manifest
        for manifest in (repository / relative / "Cargo.toml" for relative in catalog)
        if manifest.is_file()
    )
    return [Crate(manifest) for manifest in sorted(set(manifests))]
