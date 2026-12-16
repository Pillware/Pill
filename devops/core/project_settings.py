"""
The project's settings document: one reader for every devops script.

REQUIREMENTS: Python 3.11+ (`tomllib`) and PyYAML.

DESCRIPTION
    `project_settings.yaml` is a project's committed settings document, and
    `project_settings.local.yaml` beside it is the optional uncommitted
    override only a local build reads (`read_local=True`). `ProjectSettings`
    parses the document once and answers what the devops scripts check of it:
    the `host`, `engine` and `editor` sections, the `modules:` table, the
    enabled and disabled module lists, the renderer the enabled modules select,
    its build options, and the project's name and artifact binary name.

    The resolved values a build bakes come from `core.settings_tool`, the Rust
    resolver; this module reads the raw document, including the keys the
    resolver does not report.

USAGE
  from core.project_settings import ProjectSettings

  settings = ProjectSettings(project_root, read_local=True)
  settings.renderer()        # the renderer module name, or None
  settings.module_list()     # the enabled modules plus the renderer's data crate

--- SCRIPT ---
"""

from pathlib import Path
from typing import Optional

import yaml

from .paths import REPOSITORY_ROOT
from .workspace_graph import declared_renderer_data, module_crate_directory

PROJECT_SETTINGS_FILE_NAME = "project_settings.yaml"
# The local override beside it: read only when asked, because a shipped
# artifact must be the one the committed settings describe.
LOCAL_PROJECT_SETTINGS_FILE_NAME = "project_settings.local.yaml"
# The `host.renderer` value that selects no renderer at all.
NO_RENDERER = "none"


def merge_settings(base: dict, override: dict) -> dict:
    """Returns `base` with `override` laid over it, table by table."""
    merged = dict(base)
    for key, value in override.items():
        if isinstance(value, dict) and isinstance(merged.get(key), dict):
            merged[key] = merge_settings(merged[key], value)
        else:
            merged[key] = value
    return merged


def read_document(project_root: Path, *, read_local: bool = False) -> dict:
    """Parses the project's settings document, or raises FileNotFoundError.

    When `read_local` is set, `project_settings.local.yaml` is merged over it,
    entry by entry and module by module.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    if not settings_path.is_file():
        raise FileNotFoundError(
            f"no {PROJECT_SETTINGS_FILE_NAME} in project root {project_root}"
        )
    with settings_path.open(encoding="utf-8") as handle:
        data = yaml.safe_load(handle) or {}
    if not isinstance(data, dict):
        raise ValueError(f"{settings_path}: the top level is not a mapping")
    local_path = project_root / LOCAL_PROJECT_SETTINGS_FILE_NAME
    if read_local and local_path.is_file():
        with local_path.open(encoding="utf-8") as handle:
            local = yaml.safe_load(handle) or {}
        if not isinstance(local, dict):
            raise ValueError(f"{local_path}: the top level is not a mapping")
        data = merge_settings(data, local)
    return data


class ProjectSettings:
    """One project's settings document, parsed once.

    Every answer is read from the document held here, so a caller that asks
    several keys opens the file once.
    """

    def __init__(self, project_root: Path, *, read_local: bool = False):
        self.project_root = Path(project_root)
        self.read_local = read_local
        self.settings_path = self.project_root / PROJECT_SETTINGS_FILE_NAME
        self.document = read_document(self.project_root, read_local=read_local)

    def section(self, entry: str) -> dict:
        """Returns one entry's settings (`host`, `engine` or `editor`)."""
        section = self.document.get(entry) or {}
        if not isinstance(section, dict):
            raise ValueError(f"{self.settings_path}: `{entry}:` must be a mapping")
        return section

    def modules(self) -> dict:
        """Returns the `modules:` table, as a mapping of module entries."""
        modules = self.document.get("modules") or {}
        if not isinstance(modules, dict):
            raise ValueError(
                f"{self.settings_path}: `modules:` must be a mapping of module entries"
            )
        return modules

    def listed_module_list(self) -> list:
        """Returns the modules the file turns on, in the order it lists them."""
        enabled = []
        for name, entry in self.modules().items():
            if entry is None:
                continue
            if not isinstance(entry, dict):
                raise ValueError(
                    f"{self.settings_path}: `modules.{name}` must be a mapping"
                )
            if entry.get("enabled") is True:
                enabled.append(str(name))
        return enabled

    def disabled_module_list(self) -> list:
        """Returns the modules the file turns off, in the order it lists them."""
        return [
            str(name)
            for name, entry in self.modules().items()
            if isinstance(entry, dict) and entry.get("enabled") is False
        ]

    def module_list(self) -> list:
        """Returns the modules a build links: the enabled ones, plus the data
        crate each enabled module declares in its own manifest.

        A renderer names the crate it draws with (`renderer_data`), so a project
        lists the renderer and gets that crate with it. Listing the crate too
        stays legal: it is already in the list and is not added twice.
        `host.renderer: none` adds nothing, because a build that draws with no
        renderer needs no crate for one.
        """
        enabled = self.listed_module_list()
        requested = str(self.section("host").get("renderer") or "").strip()
        if requested == NO_RENDERER:
            return enabled
        disabled = self.disabled_module_list()
        modules = list(enabled)
        for name in enabled:
            data_crate = declared_renderer_data(module_crate_directory(REPOSITORY_ROOT, name))
            if data_crate is None or data_crate == name:
                continue
            if data_crate in disabled:
                raise ValueError(
                    f"{self.settings_path}: renderer {name} draws with {data_crate}, "
                    "which the project lists with `enabled: false`: drop that entry, "
                    "because the renderer brings the crate"
                )
            if data_crate not in modules:
                modules.append(data_crate)
        return modules

    def renderer(self) -> Optional[str]:
        """Returns the renderer the enabled modules select, or None for headless.

        A renderer is an enabled module whose manifest names the data crate it
        draws with (`renderer_data`). `host.renderer: none` selects none; a
        `host.renderer` name must be an enabled module. Its data crate need not
        be listed: `module_list` adds it.
        """
        enabled = self.module_list()
        requested = str(self.section("host").get("renderer") or "").strip()
        if requested == NO_RENDERER:
            return None
        if requested:
            if requested not in enabled:
                raise ValueError(
                    f"{self.settings_path}: `host.renderer` names {requested}, which the "
                    "project does not list with `enabled: true`"
                )
            renderer = requested
        else:
            renderers = [
                name
                for name in enabled
                if declared_renderer_data(module_crate_directory(REPOSITORY_ROOT, name))
                is not None
            ]
            if not renderers:
                return None
            if len(renderers) > 1:
                raise ValueError(
                    f"{self.settings_path}: the project enables two renderers, "
                    f"{renderers[0]} and {renderers[1]}: enable one"
                )
            renderer = renderers[0]
        data_crate = declared_renderer_data(module_crate_directory(REPOSITORY_ROOT, renderer))
        if data_crate is None:
            raise ValueError(
                f"renderer {renderer} does not name its data crate: add "
                '`renderer_data = "<crate>"` under [package.metadata.pill] '
                "in its manifest"
            )
        return renderer

    def renderer_features(self) -> list:
        """Returns the renderer build options the project turns on, by name.

        A build option is a module setting under `modules.<renderer>.build`; the
        option's name is the cargo feature it turns on. The renderer's manifest
        declares which features it has, and the host and the shipping generator
        check the name against it.
        """
        renderer = self.renderer()
        if renderer is None:
            return []
        entry = self.modules().get(renderer) or {}
        build = entry.get("build") or {}
        if not isinstance(build, dict):
            raise ValueError(
                f"{self.settings_path}: `modules.{renderer}.build` "
                "must be a mapping of option names to true or false"
            )
        return [str(name) for name, enabled in build.items() if enabled is True]

    def project_name(self) -> str:
        """Returns the required project `name`.

        The name drives the artifact filename and the window title, so a
        settings file without one is an error, not a silent default.
        """
        name = str(self.document.get("name") or "").strip()
        if not name:
            raise ValueError(
                f"{self.settings_path} must declare a `name` (used for the window title)"
            )
        return name

    def build_binary_name(self) -> str:
        """Returns the required `build_binary_name`.

        It is the artifact file base, so it must contain only letters, digits
        and underscores (no spaces or special characters).
        """
        value = str(self.document.get("build_binary_name") or "").strip()
        if not value or not all(
            character.isascii() and (character.isalnum() or character == "_")
            for character in value
        ):
            raise ValueError(
                f"{self.settings_path} must declare a `build_binary_name` with only "
                "letters, digits and underscores (no spaces or special characters)"
            )
        return value


def load_settings(project_root: Path, *, read_local: bool = False) -> dict:
    """Loads the project's settings document, one read, or raises
    FileNotFoundError when the project holds none.
    """
    return read_document(project_root, read_local=read_local)


def settings_section(project_root: Path, entry: str, *, read_local: bool = False) -> dict:
    """Returns one entry's settings (`host`, `engine` or `editor`)."""
    return ProjectSettings(project_root, read_local=read_local).section(entry)


def modules(project_root: Path, *, read_local: bool = False) -> dict:
    """Returns the `modules:` table of a project's settings document."""
    return ProjectSettings(project_root, read_local=read_local).modules()


def load_module_list(project_root: Path, *, read_local: bool = False) -> list:
    """Returns the modules a project links: the enabled ones plus the data
    crate each enabled renderer declares."""
    return ProjectSettings(project_root, read_local=read_local).module_list()


def load_listed_module_list(project_root: Path, *, read_local: bool = False) -> list:
    """Returns the modules the settings file turns on, in the order it lists them."""
    return ProjectSettings(project_root, read_local=read_local).listed_module_list()


def load_disabled_module_list(project_root: Path, *, read_local: bool = False) -> list:
    """Returns the modules the settings file turns off, in the order it lists them."""
    return ProjectSettings(project_root, read_local=read_local).disabled_module_list()


def load_renderer(project_root: Path, *, read_local: bool = False) -> Optional[str]:
    """Returns the renderer the enabled modules select, or None for headless."""
    return ProjectSettings(project_root, read_local=read_local).renderer()


def load_renderer_features(project_root: Path, *, read_local: bool = False) -> list:
    """Returns the renderer build options the project turns on, by name."""
    return ProjectSettings(project_root, read_local=read_local).renderer_features()
