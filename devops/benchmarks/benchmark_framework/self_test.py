"""
Known-answer checks for the statistics, the comparison and the log parsers.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    `pill_lab.py self-test` runs these. They take a second and need no engine
    build, so they are the check to run after changing anything in this
    package. Each check states the answer it expects:

      * the exact Mann-Whitney p-value of two separated samples of five is
        2 / C(10, 5);
      * identical runs compare as unchanged; a clear 20% shift over ten
        samples is a regression; the same shift over three samples is "too
        few samples"; two overlapping noisy runs are "noise";
      * the log parsers read the real host lines they were written against;
      * the measurement recorder refuses an unknown unit, and a document it
        builds validates.

--- SCRIPT ---
"""

# Standard library
import math
import random
from typing import Callable, List, Tuple

# Current package
from . import comparison, host_logs, measurement, statistics
from .processes import TimedLine
from .startup_timeline import module_spans


def _metric(identifier: str, samples: List[float], better: str = "lower") -> dict:
    """A metric document with `samples`, summarized like a stored one."""
    return {
        "id": identifier,
        "label": identifier,
        "group": "",
        "unit": "ms",
        "better": better,
        "samples": samples,
        "summary": statistics.summarize(samples),
    }


def check_exact_rank_test() -> None:
    """Separated samples of five: p = 2/252, exactly."""
    p_value = statistics.mann_whitney_p_value([1, 2, 3, 4, 5], [6, 7, 8, 9, 10])
    assert p_value is not None and math.isclose(p_value, 2 / 252, rel_tol=1e-9), p_value
    same = statistics.mann_whitney_p_value([1, 2, 3, 4, 5], [1, 2, 3, 4, 5])
    assert same is not None and same > 0.9, same


def check_tied_rank_test() -> None:
    """Tied samples take the normal approximation and stay symmetric."""
    forward = statistics.mann_whitney_p_value([1, 2, 3, 3, 4, 5], [3, 4, 5, 5, 6, 7])
    backward = statistics.mann_whitney_p_value([3, 4, 5, 5, 6, 7], [1, 2, 3, 3, 4, 5])
    assert forward is not None and backward is not None
    assert math.isclose(forward, backward), (forward, backward)
    assert 0.01 < forward < 0.2, forward


def check_summary() -> None:
    """Median, quartiles and the interval of a known sample."""
    summary = statistics.summarize([5.0, 1.0, 4.0, 2.0, 3.0])
    assert summary is not None
    assert summary["median"] == 3.0 and summary["minimum"] == 1.0 and summary["maximum"] == 5.0
    assert summary["quartile_low"] == 2.0 and summary["quartile_high"] == 4.0
    assert summary["confidence_low"] <= 3.0 <= summary["confidence_high"]
    assert statistics.summarize([]) is None


def check_verdicts() -> None:
    """Each rung of the comparison ladder, from a constructed pair of runs."""
    generator = random.Random(11)
    base = [100.0 + generator.gauss(0, 1.0) for _ in range(10)]
    shifted = [value * 1.2 for value in base]
    assert comparison.compare_metric(_metric("a", base), _metric("a", list(base)))["verdict"] == "unchanged"
    assert comparison.compare_metric(_metric("a", shifted), _metric("a", base))["verdict"] == "regressed"
    assert comparison.compare_metric(_metric("a", base), _metric("a", shifted))["verdict"] == "improved"
    few = comparison.compare_metric(_metric("a", shifted[:3]), _metric("a", base[:3]))
    assert few["verdict"] == "too_few_samples", few
    noisy_base = [100.0, 140.0, 90.0, 160.0, 95.0, 150.0]
    noisy_current = [110.0, 150.0, 92.0, 170.0, 99.0, 155.0]
    noisy = comparison.compare_metric(_metric("a", noisy_current), _metric("a", noisy_base))
    assert noisy["verdict"] == "noise", noisy
    higher = comparison.compare_metric(_metric("a", shifted, "higher"), _metric("a", base, "higher"))
    assert higher["verdict"] == "improved", higher
    assert comparison.compare_metric(_metric("a", base), None)["verdict"] == "only_current"


def check_parsers() -> None:
    """The host lines the parsers were written against."""
    assert host_logs.parse_heartbeat("[23:53:40:290] INFO  engine::engine  Heartbeat | fps=17.4 entity_count=200001") == (
        17.4,
        200001,
    )
    assert host_logs.parse_heartbeat("Heartbeat | fps=60 entity_count=3") == (60.0, 3)
    reload = host_logs.parse_hot_reload_finished(
        "Hot reload finished | duration=(build=1040ms, stage=1.0ms, load=1.3ms, init=0.2ms, migrate=0.1ms)"
        " | size=4.0MB | module=pill_spline | kind=extension | number=1"
    )
    assert reload == {
        "module": "pill_spline",
        "build_ms": 1040.0,
        "stage_ms": 1.0,
        "load_ms": 1.3,
        "init_ms": 0.2,
        "migrate_ms": 0.1,
    }, reload
    crates = host_logs.parse_crates_rebuilt("    crates rebuilt by cargo: pill_spline 370ms | host_module_pill_spline 1.22s")
    assert crates == [("pill_spline", 370.0), ("host_module_pill_spline", 1220.0)], crates
    assert host_logs.parse_total_reload_milliseconds("Total cascaded reload duration: 3.52s (3516ms)") == 3516.0
    assert host_logs.parse_duration_milliseconds("1m 2s") == 62000.0
    table = [
        "│ elapsed: 2.99s    builds: 2    reloads: 0",
        "│ host RSS 85.6MB (peak 88.0MB)    cargo child peak RSS 12.1MB",
        "│ ",
        "│ module          kind       build  stage      load     init   size  imports",
        "│ ──────────────────────────────────────",
        "│ startup batch   extension  1.88s      -         -        -      -        -",
        "│ pill_rendering  extension      -  2.4ms     1.1ms    1.7ms  4.0MB       11",
        "│ pills_rust      project        -  7.3ms  1389.4ms  952.0ms  4.5MB       13",
        "│ total                      1.88s  9.7ms  1390.5ms  953.8ms  8.4MB",
        "[23:53:37:119] INFO  engine::engine  Entering project loop.",
    ]
    gpu_lines = [
        "[01:40:00:000] INFO  engine::rendering  GPU timestamps",
        "│ shadow                  :  0.412 ms",
        "│ geometry                : 12.050 ms",
        "[01:40:00:001] INFO  engine::rendering  something else : 3.0 ms",
        "[01:40:04:000] INFO  engine::rendering  GPU timestamps",
        "│ shadow                  :  0.398 ms",
    ]
    reports = host_logs.parse_gpu_timestamp_blocks(gpu_lines)
    assert reports == [{"shadow": 0.412, "geometry": 12.05}, {"shadow": 0.398}], reports
    assert host_logs.parse_surface_size(
        "INFO  engine::rendering  attaching the engine renderer to the window surface | width=1280 height=720"
    ) == (1280, 720)
    analytics = host_logs.parse_startup_analytics(table)
    assert analytics is not None
    assert analytics["elapsed_ms"] == 2990.0 and analytics["host_rss_megabytes"] == 85.6
    names = [row["name"] for row in analytics["modules"]]
    assert names == ["startup batch", "pill_rendering", "pills_rust"], names
    assert analytics["modules"][2]["load_ms"] == 1389.4


def check_module_spans() -> None:
    """A two-module startup splits into prepare, register and settle."""
    texts: List[Tuple[float, str]] = [
        (100.0, 'module build started | step=1 steps=2 module="pill_rendering"'),
        (380.0, 'module DLL loaded successfully | module="pill_rendering" abi_version=1'),
        (390.0, 'loadable artifact loaded | module="pill_rendering" owner=1 kind="extension"'),
        (420.0, 'watching for source changes | module="pill_rendering" watch_directory=x'),
        (430.0, 'module build started | step=2 steps=2 module="pills_rust"'),
        (2100.0, 'module DLL loaded successfully | module="pills_rust" abi_version=1'),
        (3000.0, 'watching for source changes | module="pills_rust" watch_directory=y'),
        (3010.0, "Entering project loop. Edit ..."),
    ]
    lines = [TimedLine(index, seconds / 1000.0, text) for index, (seconds, text) in enumerate(texts)]
    spans = module_spans(lines)
    assert [span.module for span in spans] == ["pill_rendering", "pills_rust"]
    first, second = spans
    assert math.isclose(first.ended - first.started, 330.0) and math.isclose(first.registered, 390.0)
    assert math.isclose(second.registered, 3000.0) and math.isclose(second.ended, 3010.0)


def check_measurement_schema() -> None:
    """The recorder refuses an unknown unit; a document it builds validates."""
    recorder = measurement.MeasurementRecorder()
    try:
        recorder.metric("bad", "bad", unit="furlongs")
    except measurement.MeasurementError:
        pass
    else:
        raise AssertionError("an unknown unit was accepted")
    recorder.add_sample("frame", 16.0, label="frame time", unit="ms")
    recorder.add_sample("frame", 17.0)
    document = {
        "format": measurement.FORMAT_NAME,
        "schema_version": measurement.SCHEMA_VERSION,
        "benchmark": "self_test",
        "run_id": "self_test_2026-01-01_00-00-00",
        "timestamp": "2026-01-01T00:00:00+00:00",
        "metrics": recorder.metrics_document(),
    }
    assert measurement.validate_document(document) == [], measurement.validate_document(document)
    assert document["metrics"][0]["summary"]["median"] == 16.5


def check_metrics_export_reader() -> None:
    """The reader takes complete lines only, and each call returns only what is new."""
    import tempfile
    from pathlib import Path

    from .metrics_export import MetricsExportReader

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "metrics.jsonl"
        path.write_text(
            '{"format":"pill-metrics","version":1,"pid":1,"flush_interval_ms":250}\n'
            '{"t":0.25,"metric":"engine.frame_time_ms","kind":"histogram","values":[16.5,17.0]}\n'
            '{"t":0.25,"metric":"ecs.entities","kind":"gauge","value":3}\n'
            '{"t":0.5,"metric":"engine.frame_time_ms","kind":"hist',
            encoding="utf-8",
        )
        reader = MetricsExportReader(path)
        first = reader.read_new()
        assert first.histogram("engine.frame_time_ms") == [16.5, 17.0], first.records
        assert first.gauge("ecs.entities") == 3.0
        # The half-written line waits until its newline arrives.
        with path.open("a", encoding="utf-8") as handle:
            handle.write('ogram","values":[18.0,null]}\n')
        second = reader.read_new()
        assert second.histogram("engine.frame_time_ms") == [18.0], second.records
        assert reader.read_new().records == []


CHECKS: List[Tuple[str, Callable[[], None]]] = [
    ("exact rank test", check_exact_rank_test),
    ("tied rank test", check_tied_rank_test),
    ("summary", check_summary),
    ("comparison verdicts", check_verdicts),
    ("log parsers", check_parsers),
    ("module spans", check_module_spans),
    ("measurement schema", check_measurement_schema),
    ("metrics export reader", check_metrics_export_reader),
]


def run() -> int:
    """Runs every check; returns 0 when all pass."""
    failures = 0
    for name, check in CHECKS:
        try:
            check()
            print(f"  [OK]   {name}")
        except AssertionError as error:
            failures += 1
            print(f"  [FAIL] {name}: {error}")
    print(f"\n  {len(CHECKS) - failures}/{len(CHECKS)} checks passed")
    return 1 if failures else 0
