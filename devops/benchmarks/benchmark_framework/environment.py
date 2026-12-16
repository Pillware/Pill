"""
The git, machine and toolchain snapshot every measurement carries.

REQUIREMENTS: Python 3.11+ (standard library only); git, rustc and cargo on
PATH for their fields (a missing tool leaves its field out).

DESCRIPTION
    A timing means little without where it was taken. Every measurement file
    records:

      git          commit, branch, subject, and the dirty paths, so a run on
                   an uncommitted change says which files differed
      environment  the operating system, CPU, core counts, memory, the active
                   power plan (Windows), Python and the Rust / .NET toolchain

    The comparison reports a field that differs between two runs (another
    machine, another toolchain, another power plan) beside its verdicts,
    because those differences explain more regressions than code does.

--- SCRIPT ---
"""

# Standard library
import os
import platform
import re
import subprocess
from typing import Any, Dict, List, Optional

# Current package
from .locations import REPOSITORY_ROOT

# How many dirty paths a measurement lists before it only counts them.
DIRTY_PATHS_LISTED = 40
# A tool query that takes longer than this is abandoned and its field left out.
TOOL_QUERY_TIMEOUT_SECONDS = 15


def _run_tool(command: List[str], working_directory: Optional[str] = None) -> Optional[str]:
    """The trimmed stdout of `command`, or None when it fails or is missing."""
    try:
        completed = subprocess.run(
            command,
            cwd=working_directory or str(REPOSITORY_ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=TOOL_QUERY_TIMEOUT_SECONDS,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if completed.returncode != 0:
        return None
    return completed.stdout.strip()


def git_snapshot() -> Dict[str, Any]:
    """The repository state the run measured: commit, branch and dirty paths."""
    commit = _run_tool(["git", "rev-parse", "HEAD"])
    if commit is None:
        return {"available": False}
    snapshot: Dict[str, Any] = {
        "available": True,
        "commit": commit,
        "commit_short": commit[:10],
        "branch": _run_tool(["git", "rev-parse", "--abbrev-ref", "HEAD"]) or "",
        "subject": _run_tool(["git", "log", "-1", "--format=%s"]) or "",
        "commit_date": _run_tool(["git", "log", "-1", "--format=%cI"]) or "",
    }
    status = _run_tool(["git", "status", "--porcelain", "--untracked-files=no"]) or ""
    dirty_paths = [line[3:].strip() for line in status.splitlines() if line.strip()]
    snapshot["dirty"] = bool(dirty_paths)
    snapshot["dirty_file_count"] = len(dirty_paths)
    snapshot["dirty_paths"] = dirty_paths[:DIRTY_PATHS_LISTED]
    return snapshot


def _windows_processor_name() -> Optional[str]:
    """The marketing name of the first CPU, read from the Windows registry."""
    try:
        import winreg  # type: ignore[import-not-found]

        with winreg.OpenKey(
            winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
        ) as key:
            name, _ = winreg.QueryValueEx(key, "ProcessorNameString")
            return str(name).strip()
    except (ImportError, OSError):
        return None


def _windows_memory_gigabytes() -> Optional[float]:
    """Installed physical memory in GiB, through `GlobalMemoryStatusEx`."""
    try:
        import ctypes

        class MemoryStatus(ctypes.Structure):
            """The `MEMORYSTATUSEX` structure the call fills."""

            _fields_ = [
                ("length", ctypes.c_ulong),
                ("memory_load", ctypes.c_ulong),
                ("total_physical", ctypes.c_ulonglong),
                ("available_physical", ctypes.c_ulonglong),
                ("total_page_file", ctypes.c_ulonglong),
                ("available_page_file", ctypes.c_ulonglong),
                ("total_virtual", ctypes.c_ulonglong),
                ("available_virtual", ctypes.c_ulonglong),
                ("available_extended_virtual", ctypes.c_ulonglong),
            ]

        status = MemoryStatus()
        status.length = ctypes.sizeof(MemoryStatus)
        if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):  # type: ignore[attr-defined]
            return None
        return round(status.total_physical / (1024 ** 3), 1)
    except (AttributeError, OSError, ValueError):
        return None


def _windows_power_plan() -> Optional[str]:
    """The active power plan's name, e.g. `Balanced` or `High performance`."""
    output = _run_tool(["powercfg", "/getactivescheme"])
    if not output:
        return None
    match = re.search(r"\(([^)]+)\)\s*$", output)
    return match.group(1) if match else output


def _linux_processor_name() -> Optional[str]:
    """The first `model name` line of `/proc/cpuinfo`."""
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as cpu_information:
            for line in cpu_information:
                if line.lower().startswith("model name"):
                    return line.split(":", 1)[1].strip()
    except OSError:
        return None
    return None


def _linux_memory_gigabytes() -> Optional[float]:
    """`MemTotal` from `/proc/meminfo`, in GiB."""
    try:
        with open("/proc/meminfo", encoding="utf-8") as memory_information:
            for line in memory_information:
                if line.startswith("MemTotal:"):
                    return round(int(line.split()[1]) / (1024 ** 2), 1)
    except (OSError, ValueError, IndexError):
        return None
    return None


def _physical_core_count() -> Optional[int]:
    """Physical cores, when the platform can tell them apart from logical ones."""
    if os.name == "nt":
        output = _run_tool(
            [
                "powershell",
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_Processor | Measure-Object NumberOfCores -Sum).Sum",
            ]
        )
        if output and output.strip().isdigit():
            return int(output.strip())
    return None


def environment_snapshot(include_dotnet: bool = False) -> Dict[str, Any]:
    """The machine and toolchain the run executed on.

    `include_dotnet` adds the .NET SDK version, for the benchmarks that build
    managed code; asking costs a fraction of a second, so the others skip it.
    """
    snapshot: Dict[str, Any] = {
        "os": f"{platform.system()} {platform.release()}",
        "os_version": platform.version(),
        "architecture": platform.machine(),
        "hostname": platform.node(),
        "python": platform.python_version(),
        "logical_cpus": os.cpu_count(),
    }
    # The platform-specific probes; a probe that cannot answer leaves no field.
    if os.name == "nt":
        snapshot["cpu"] = _windows_processor_name() or platform.processor()
        snapshot["ram_gb"] = _windows_memory_gigabytes()
        snapshot["power_plan"] = _windows_power_plan()
        snapshot["physical_cores"] = _physical_core_count()
    else:
        snapshot["cpu"] = _linux_processor_name() or platform.processor()
        snapshot["ram_gb"] = _linux_memory_gigabytes()

    rustc_version = _run_tool(["rustc", "-vV"])
    if rustc_version:
        lines = rustc_version.splitlines()
        snapshot["rustc"] = lines[0] if lines else rustc_version
        for line in lines:
            if line.startswith("host:"):
                snapshot["host_triple"] = line.split(":", 1)[1].strip()
    snapshot["cargo"] = _run_tool(["cargo", "-V"])
    if include_dotnet:
        snapshot["dotnet"] = _run_tool(["dotnet", "--version"])
    return {key: value for key, value in snapshot.items() if value not in (None, "")}


# The environment fields a comparison reports when they differ. Hostname and
# Python are left out: neither moves a timing.
COMPARED_ENVIRONMENT_FIELDS = (
    "os",
    "os_version",
    "cpu",
    "logical_cpus",
    "ram_gb",
    "power_plan",
    "rustc",
    "cargo",
    "dotnet",
)
