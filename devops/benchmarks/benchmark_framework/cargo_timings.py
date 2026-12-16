"""
Cargo's `--timings` reports: reading them, sorting their crates, recording them.

REQUIREMENTS: Python 3.8+ (standard library only); cargo on PATH for
`CrateCatalogue.for_project`.

DESCRIPTION
    `cargo build --timings` writes an HTML report whose summary table and
    embedded `UNIT_DATA` array describe every unit the build ran: the crate,
    what was compiled (its library, a binary, its build script, or the build
    script's run), when the unit started and how long it took, and which units
    it unblocked. `read_report` turns one report into a `TimingsReport`.

    From a report this module derives what a build benchmark records:

      wall time            the report's `Total time`
      summed unit time     every unit's duration added up: the CPU-side cost,
                           which a machine with fewer cores pays as wall time
      by kind              that sum split into modules, engine crates and
                           external crates (`CrateCatalogue`)
      every module         one metric per unit of a module crate: an
                           extension's crates, an editor module, the
                           host-generated wrappers, the project, the shipping
                           bundle (whose build script run packs the assets)
      every engine crate   one metric per unit of the other local crates
      slowest external     the slowest registry and git crates, one metric each
      critical path        the chain of units the build waited on, ending at
                           the last unit to finish (attached, not a metric:
                           the chain differs between runs)

    The report itself is copied under the run's scratch folder, so a run's
    attachments point at the HTML cargo drew.

--- SCRIPT ---
"""

# Standard library
import json
import re
import shutil
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Sequence, Set

# Current package
from .locations import MODULES_ROOT, repository_relative
from .measurement import MeasurementRecorder
from .processes import BenchmarkFailure

UNIT_DATA_PATTERN = re.compile(r"const UNIT_DATA = (\[.*?\]);\s*\n", re.S)
# One row of the report's summary table: `<td>Total time:</td><td>72.9s (1m 12.9s)</td>`.
SUMMARY_ROW_PATTERN = re.compile(r"<td>([^<]+?):</td><td>([^<]*)</td>")
# The leading seconds of `Total time`, and the rounded fallback older reports carry.
TOTAL_TIME_PATTERN = re.compile(r"^\s*([0-9.]+)s")
DURATION_CONSTANT_PATTERN = re.compile(r"\bDURATION = ([0-9.]+);")
# A package in the `Targets` row: `pill_editor 0.1.0 ( pill_editor "bin")`.
TARGET_PACKAGE_PATTERN = re.compile(r"([A-Za-z0-9_\-]+) \d+\.\d+\.\d+")
# A package name in a manifest's `[package]` table.
MANIFEST_PACKAGE_NAME_PATTERN = re.compile(r'^\[package\][^\[]*?^name\s*=\s*"([^"]+)"', re.S | re.M)

CATEGORY_MODULES = "modules"
CATEGORY_ENGINE = "engine"
CATEGORY_EXTERNAL = "external"
CATEGORY_LABELS = {
    CATEGORY_MODULES: "modules",
    CATEGORY_ENGINE: "engine crates",
    CATEGORY_EXTERNAL: "external crates",
}
# The host-generated wrapper crates that build a module's or a project's DLL.
GENERATED_WRAPPER_PREFIXES = ("host_module_", "host_project_")
DEFAULT_SLOWEST_EXTERNAL_COUNT = 25
# A crate cargo compiles more than once in one build (for a proc macro and for
# the target, or with two feature sets) is one entry with the copies summed.
COPIES_NOTE = " A crate compiled more than once in the build counts every copy, and its label says how many."


@dataclass(frozen=True)
class CompiledUnit:
    """One unit of a cargo build, as the timings report lists it."""

    index: int
    crate: str
    version: str
    # `lib`, `bin`, `cdylib`, ..., `build script` (compiling it) or
    # `build script run` (running it).
    kind: str
    start_seconds: float
    duration_seconds: float
    unblocked_indices: tuple

    @property
    def end_seconds(self) -> float:
        """When the unit finished, in seconds since the build started."""
        return self.start_seconds + self.duration_seconds

    @property
    def display_name(self) -> str:
        """`pill_core`, or `pill_editor (bin)`, `pill_shipping_bundle (build script run)`."""
        return self.crate if self.kind == "lib" else f"{self.crate} ({self.kind})"


@dataclass
class TimingsReport:
    """One `cargo build --timings` report."""

    path: Path
    targets: str
    profile: str
    wall_seconds: float
    dirty_unit_count: Optional[int]
    concurrency: str
    units: List[CompiledUnit] = field(default_factory=list)

    @property
    def summed_unit_seconds(self) -> float:
        """Every unit's duration added up."""
        return sum(unit.duration_seconds for unit in self.units)

    def target_packages(self) -> List[str]:
        """The packages the build was asked for, from the `Targets` row."""
        return TARGET_PACKAGE_PATTERN.findall(self.targets)

    def critical_chain(self) -> List[CompiledUnit]:
        """The units the build waited on, first to last.

        Starts at the unit that finished last and walks back, each time to the
        unit that unblocked the current one and finished last among those that
        did. Units with no recorded unblocker end the walk.
        """
        if not self.units:
            return []
        unblockers: Dict[int, List[CompiledUnit]] = {}
        for unit in self.units:
            for unblocked_index in unit.unblocked_indices:
                unblockers.setdefault(unblocked_index, []).append(unit)
        current = max(self.units, key=lambda unit: unit.end_seconds)
        chain = [current]
        visited = {current.index}
        # The latest-finishing unblocker of the current unit is the one it waited for.
        while current.index in unblockers:
            candidates = [unit for unit in unblockers[current.index] if unit.index not in visited]
            if not candidates:
                break
            current = max(candidates, key=lambda unit: unit.end_seconds)
            chain.append(current)
            visited.add(current.index)
        return list(reversed(chain))


def _unit_kind(raw_unit: Dict[str, Any]) -> str:
    """What a raw `UNIT_DATA` entry compiled: `lib`, `bin`, `build script`, ..."""
    if raw_unit.get("mode") == "run-custom-build":
        return "build script run"
    target_text = raw_unit.get("target") or ""
    if "build-script" in target_text:
        return "build script"
    # A non-library target is spelled `<name> "bin"`; the quoted word is its kind.
    quoted = re.findall(r'"([^"]+)"', target_text)
    return quoted[-1] if quoted else "lib"


def parse_report_text(text: str, path: Path) -> TimingsReport:
    """A `TimingsReport` from the HTML of one report.

    Raises `BenchmarkFailure` when the HTML carries no `UNIT_DATA`, which
    means cargo changed its report format.
    """
    match = UNIT_DATA_PATTERN.search(text)
    if not match:
        raise BenchmarkFailure(f"{repository_relative(path)} carries no UNIT_DATA; cargo's report format changed")
    summary = {key.strip(): value.strip() for key, value in SUMMARY_ROW_PATTERN.findall(text)}
    total_time = TOTAL_TIME_PATTERN.match(summary.get("Total time", ""))
    if total_time:
        wall_seconds = float(total_time.group(1))
    else:
        duration_constant = DURATION_CONSTANT_PATTERN.search(text)
        wall_seconds = float(duration_constant.group(1)) if duration_constant else 0.0
    dirty_text = summary.get("Dirty units", "")
    units = []
    # One `CompiledUnit` per entry, keeping cargo's own unit numbering.
    for raw_unit in json.loads(match.group(1)):
        units.append(
            CompiledUnit(
                index=int(raw_unit.get("i", len(units))),
                crate=str(raw_unit.get("name", "?")),
                version=str(raw_unit.get("version", "")),
                kind=_unit_kind(raw_unit),
                start_seconds=float(raw_unit.get("start", 0.0)),
                duration_seconds=float(raw_unit.get("duration", 0.0)),
                unblocked_indices=tuple(
                    list(raw_unit.get("unblocked_units") or []) + list(raw_unit.get("unblocked_rmeta_units") or [])
                ),
            )
        )
    return TimingsReport(
        path=path,
        targets=summary.get("Targets", ""),
        profile=summary.get("Profile", ""),
        wall_seconds=wall_seconds,
        dirty_unit_count=int(dirty_text) if dirty_text.isdigit() else None,
        concurrency=summary.get("Max concurrency", ""),
        units=units,
    )


def read_report(path: Path) -> TimingsReport:
    """The `TimingsReport` cargo wrote at `path`."""
    return parse_report_text(path.read_text(encoding="utf-8", errors="replace"), path)


def reports_written_since(directory: Path, since_epoch_seconds: float) -> List[Path]:
    """The timestamped reports cargo wrote into `directory` since then, oldest first.

    Cargo writes `cargo-timing-<stamp>.html` and overwrites `cargo-timing.html`
    beside it; only the stamped copies are returned, so each build appears once.
    """
    if not directory.is_dir():
        return []
    reports = [
        path
        for path in directory.glob("cargo-timing-*.html")
        if path.stat().st_mtime >= since_epoch_seconds - 1.0
    ]
    return sorted(reports, key=lambda path: path.stat().st_mtime)


def _package_name(manifest: Path) -> Optional[str]:
    """The `[package] name` of a manifest, or None when it has no package table."""
    try:
        match = MANIFEST_PACKAGE_NAME_PATTERN.search(manifest.read_text(encoding="utf-8", errors="replace"))
    except OSError:
        return None
    return match.group(1) if match else None


class CrateCatalogue:
    """Which crates of a build are modules, which are the engine's, which are external.

    A module is a crate the host builds into a loadable DLL in development, or
    the shipping bundle links in its place: an extension's runtime and editor
    crates (anything under `modules/extensions/`), an editor module (a
    manifest tagging `editor_frontend`), the host-generated `host_module_*`
    and `host_project_*` wrappers, the project's own crates and the shipping
    bundle. Every other workspace crate is the engine's; anything else came
    from a registry or git.
    """

    def __init__(self, module_crates: Iterable[str], engine_crates: Iterable[str]) -> None:
        self.module_crates: Set[str] = set(module_crates)
        self.engine_crates: Set[str] = set(engine_crates) - self.module_crates

    @classmethod
    def for_project(cls, project_root: Path, extra_module_crates: Sequence[str] = ()) -> "CrateCatalogue":
        """The catalogue of the workspace's members plus one project's crates.

        Runs `cargo metadata --no-deps` in `modules/`. The project's crates are
        every manifest in its root and one folder below it (the project crate
        and its editor crate), since a project is not a workspace member.
        """
        try:
            completed = subprocess.run(
                ["cargo", "metadata", "--no-deps", "--format-version", "1", "--offline"],
                cwd=str(MODULES_ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=300,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise BenchmarkFailure(f"cannot read the workspace's crates: {error}") from error
        if completed.returncode != 0:
            raise BenchmarkFailure(f"cargo metadata failed:\n{(completed.stderr or '')[-2000:]}")
        metadata = json.loads(completed.stdout)
        extensions_root = (MODULES_ROOT / "extensions").resolve()
        module_crates: Set[str] = set(extra_module_crates)
        engine_crates: Set[str] = set()
        # Each member is a module by where it lives, its name or its tag.
        for package in metadata.get("packages", []):
            name = package["name"]
            manifest = Path(package["manifest_path"]).resolve()
            pill_metadata = (package.get("metadata") or {}).get("pill") or {}
            is_module = (
                extensions_root in manifest.parents
                or name.startswith(GENERATED_WRAPPER_PREFIXES)
                or bool(pill_metadata.get("editor_frontend"))
            )
            (module_crates if is_module else engine_crates).add(name)
        for manifest in [project_root / "Cargo.toml", *project_root.glob("*/Cargo.toml")]:
            name = _package_name(manifest) if manifest.is_file() else None
            if name:
                module_crates.add(name)
        return cls(module_crates, engine_crates)

    def category(self, crate: str) -> str:
        """`modules`, `engine` or `external`.

        A generated wrapper is a module by its name alone, because the host
        writes the wrappers when it starts, after the catalogue was read.
        """
        if crate in self.module_crates or crate.startswith(GENERATED_WRAPPER_PREFIXES):
            return CATEGORY_MODULES
        if crate in self.engine_crates:
            return CATEGORY_ENGINE
        return CATEGORY_EXTERNAL


def metric_safe(text: str) -> str:
    """`text` reduced to the characters a metric id holds."""
    return re.sub(r"[^a-z0-9_]+", "_", text.lower()).strip("_")


def copy_report(report: TimingsReport, destination_directory: Path, file_stem: str) -> Path:
    """Copies the report's HTML to `destination_directory/<file_stem>.html`; returns the copy."""
    destination_directory.mkdir(parents=True, exist_ok=True)
    destination = destination_directory / f"{file_stem}.html"
    shutil.copy2(report.path, destination)
    return destination


def record_build(
    recorder: MeasurementRecorder,
    report: TimingsReport,
    build_identifier: str,
    build_label: str,
    catalogue: CrateCatalogue,
    report_copy: Optional[Path] = None,
    measured_wall_milliseconds: Optional[float] = None,
    slowest_external_count: int = DEFAULT_SLOWEST_EXTERNAL_COUNT,
) -> Dict[str, Any]:
    """Records one build's wall time, unit time by kind, and its crates; returns its summary.

    Every metric id starts with `build_identifier`, so a benchmark that runs
    several builds per repetition keeps them apart. The wall time is
    `measured_wall_milliseconds` when the benchmark timed the cargo command
    itself (cargo's start-up and dependency resolution included), otherwise
    the report's own `Total time`. The summary (wall, summed unit time, the
    critical chain and every unit) is appended to the run's
    `attachments["builds"][build_identifier]`.
    """
    measured_by_benchmark = measured_wall_milliseconds is not None
    recorder.add_sample(
        f"{build_identifier}.wall",
        measured_wall_milliseconds if measured_by_benchmark else report.wall_seconds * 1000.0,
        label=f"{build_label}: wall time",
        unit="ms",
        better="lower",
        group="Builds",
        description=(
            f"The {build_label}'s cargo command, timed from its start to its exit."
            if measured_by_benchmark
            else f"Cargo's own `Total time` for the {build_label}."
        ),
    )
    recorder.add_sample(
        f"{build_identifier}.unit_time",
        report.summed_unit_seconds * 1000.0,
        label=f"{build_label}: summed unit time",
        unit="ms",
        better="lower",
        group="Builds",
        description=(
            "Every compiled unit's duration added up: the work the build did, which a machine with fewer "
            "cores pays as wall time."
        ),
    )
    recorder.add_sample(
        f"{build_identifier}.units",
        len(report.units),
        label=f"{build_label}: units",
        unit="count",
        better=None,
        group="Builds",
        description="How many units cargo ran: libraries, binaries, build scripts compiled and run.",
    )
    summary = _build_summary(report, catalogue, report_copy)
    recorder.attachments.setdefault("builds", {}).setdefault(build_identifier, []).append(summary)
    # A no-op build ran nothing: no kinds, no crates.
    if not report.units:
        return summary

    # The summed time per kind of crate, laid end to end against the whole.
    seconds_by_category = {category: 0.0 for category in CATEGORY_LABELS}
    for unit in report.units:
        seconds_by_category[catalogue.category(unit.crate)] += unit.duration_seconds
    category_identifiers = []
    for category, label in CATEGORY_LABELS.items():
        identifier = f"{build_identifier}.unit_time.{category}"
        recorder.add_sample(
            identifier,
            seconds_by_category[category] * 1000.0,
            label=f"{build_label}: {label}",
            unit="ms",
            better="lower",
            group=f"{build_label}: by kind",
            description=f"The summed unit time of the {label} in the {build_label}.",
        )
        category_identifiers.append(identifier)
    recorder.breakdown(
        f"{build_identifier}_by_kind",
        f"{build_label}: unit time by kind",
        category_identifiers,
        total_metric_identifier=f"{build_identifier}.unit_time",
        description="Summed unit time, not wall time: units of different kinds run side by side.",
    )

    # One metric per unit of a module and of an engine crate, slowest first.
    slowest_first = merged_units(report.units)
    module_identifiers = []
    for unit, copies in slowest_first:
        category = catalogue.category(unit.crate)
        if category == CATEGORY_EXTERNAL:
            continue
        identifier = f"{build_identifier}.{category}.{metric_safe(unit.display_name)}"
        recorder.add_sample(
            identifier,
            unit.duration_seconds * 1000.0,
            label=copies_label(unit.display_name, copies),
            unit="ms",
            better="lower",
            group=f"{build_label}: {CATEGORY_LABELS[category]}",
            description=f"This unit's time in the {build_label}, from cargo's timings report.{COPIES_NOTE}",
        )
        if category == CATEGORY_MODULES:
            module_identifiers.append(identifier)
    if module_identifiers:
        recorder.breakdown(
            f"{build_identifier}_modules",
            f"{build_label}: modules",
            module_identifiers,
            total_metric_identifier=f"{build_identifier}.unit_time.{CATEGORY_MODULES}",
            description="Every module unit's time, summed; modules compile side by side, so this is not wall time.",
        )

    # The slowest external crates, one metric each.
    external_units = [entry for entry in slowest_first if catalogue.category(entry[0].crate) == CATEGORY_EXTERNAL]
    for unit, copies in external_units[:slowest_external_count]:
        recorder.add_sample(
            f"{build_identifier}.external.{metric_safe(unit.display_name + '_' + unit.version)}",
            unit.duration_seconds * 1000.0,
            label=copies_label(f"{unit.display_name} {unit.version}", copies),
            unit="ms",
            better="lower",
            group=f"{build_label}: slowest external crates",
            description=(
                f"One of the {slowest_external_count} slowest external units of the {build_label}.{COPIES_NOTE}"
            ),
        )
    return summary


def merged_units(units: Sequence[CompiledUnit]) -> List[Any]:
    """`[(unit, copies), ...]`, slowest first, one entry per crate, kind and version.

    The returned unit carries the summed duration of every copy.
    """
    merged: Dict[Any, List[Any]] = {}
    for unit in units:
        key = (unit.crate, unit.kind, unit.version)
        if key not in merged:
            merged[key] = [unit, 1]
            continue
        first, copies = merged[key]
        merged[key] = [
            CompiledUnit(
                index=first.index,
                crate=first.crate,
                version=first.version,
                kind=first.kind,
                start_seconds=min(first.start_seconds, unit.start_seconds),
                duration_seconds=first.duration_seconds + unit.duration_seconds,
                unblocked_indices=first.unblocked_indices,
            ),
            copies + 1,
        ]
    return sorted(((unit, copies) for unit, copies in merged.values()), key=lambda entry: -entry[0].duration_seconds)


def copies_label(label: str, copies: int) -> str:
    """`syn 3.0.5`, or `syn 3.0.5 (2 copies)` when cargo compiled it twice."""
    return label if copies == 1 else f"{label} ({copies} copies)"


def _build_summary(report: TimingsReport, catalogue: CrateCatalogue, report_copy: Optional[Path]) -> Dict[str, Any]:
    """What a run attaches about one build: totals, the critical chain and every unit."""
    chain = report.critical_chain()
    return {
        "targets": report.targets,
        "profile": report.profile,
        "wall_seconds": report.wall_seconds,
        "summed_unit_seconds": round(report.summed_unit_seconds, 2),
        "dirty_units": report.dirty_unit_count,
        "concurrency": report.concurrency,
        "report": repository_relative(report_copy) if report_copy else repository_relative(report.path),
        "critical_chain": [
            {"unit": unit.display_name, "start": round(unit.start_seconds, 2), "end": round(unit.end_seconds, 2)}
            for unit in chain
        ],
        "units": [
            {
                "unit": unit.display_name,
                "version": unit.version,
                "category": catalogue.category(unit.crate),
                "start": round(unit.start_seconds, 2),
                "duration": round(unit.duration_seconds, 2),
            }
            for unit in sorted(report.units, key=lambda unit: unit.start_seconds)
        ],
    }


def describe_build(summary: Dict[str, Any], slowest_count: int = 5) -> List[str]:
    """Console lines for one recorded build: totals, slowest units and the critical chain."""
    lines = [
        f"wall {summary['wall_seconds']:.1f} s, summed unit time {summary['summed_unit_seconds']:.0f} s, "
        f"{len(summary['units'])} units"
    ]
    slowest = sorted(summary["units"], key=lambda unit: -unit["duration"])[:slowest_count]
    if slowest:
        lines.append("slowest: " + ", ".join(f"{unit['unit']} {unit['duration']:.1f} s" for unit in slowest))
    chain = summary["critical_chain"]
    if chain:
        shown = [f"{entry['unit']} ({entry['end'] - entry['start']:.1f} s)" for entry in chain if entry["end"] - entry["start"] >= 1.0]
        lines.append("critical path: " + (" -> ".join(shown) if shown else "no unit over 1 s"))
    return lines


def record_and_describe(
    recorder: MeasurementRecorder,
    report: TimingsReport,
    build_identifier: str,
    build_label: str,
    catalogue: CrateCatalogue,
    report_directory: Path,
    measured_wall_milliseconds: Optional[float] = None,
    slowest_external_count: int = DEFAULT_SLOWEST_EXTERNAL_COUNT,
    log: Any = print,
) -> Dict[str, Any]:
    """Copies one timings report beside the run, records it and logs its summary."""
    report_copy = copy_report(report, report_directory, build_identifier)
    summary = record_build(
        recorder,
        report,
        build_identifier,
        build_label,
        catalogue,
        report_copy=report_copy,
        measured_wall_milliseconds=measured_wall_milliseconds,
        slowest_external_count=slowest_external_count,
    )
    log(f"    {build_label}:")
    for line in describe_build(summary):
        log(f"      {line}")
    return summary
