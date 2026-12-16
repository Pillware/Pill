"""
The shared half of the PillMark benchmarks: PillMark's own `core` package.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    Every benchmark script under `devops/benchmarks/scenarios/` is a thin file
    that declares what it measures and how; this package owns everything they
    have in common, so a measurement file, a comparison and a viewer page mean
    the same thing for every benchmark:

      locations      the directories the benchmarks, the viewer and the
                     stored measurements live in
      statistics     summaries, bootstrap intervals and the rank test
      measurement    the measurement file's schema and the recorder a
                     benchmark fills
      environment    the git, machine and toolchain snapshot every file carries
      storage        writing, listing and selecting stored measurements
      comparison     the verdict for every metric of two measurements
      processes      launching a process and timing the lines it prints
      host_logs      parsers for the host and editor log lines benchmarks read
      runner         the command line every benchmark script shares
      reporting      the terminal tables for a run and a comparison
      viewer_server  the local HTTP server behind the PillMark viewer

    This package is imported as `core` (its folder, `devops/benchmarks/pill-mark`,
    is on `sys.path`); the repository's shared devops package is imported from
    here by its repository path, `devops.core`.

    Nothing here knows a particular benchmark: a benchmark names its metrics,
    and every consumer reads them through the one schema.

--- SCRIPT ---
"""
