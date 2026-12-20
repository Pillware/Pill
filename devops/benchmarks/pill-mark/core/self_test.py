"""
Known-answer checks for the statistics, the comparison and the log parsers.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    `pill-mark.py self-test` runs these. They take a second and need no engine
    build, so they are the check to run after changing anything in this
    package. Each check states the answer it expects:

      * the exact Mann-Whitney p-value of two separated samples of five is
        2 / C(10, 5);
      * identical runs compare as unchanged; a clear 20% shift over ten
        samples is a regression; the same shift over three samples is "too
        few samples"; two overlapping noisy runs are "noise";
      * the log parsers read the real host lines they were written against;
      * a run's log tokens are counted launch by launch, the ones that never
        appeared are named in the report, and a clean set says so;
      * the measurement recorder refuses an unknown unit, and a document it
        builds validates;
      * a cargo timings report reads into its units, their kinds, the
        critical path and the per-kind sums a build benchmark records;
      * build directories set aside for a cold build come back, and an
        interrupted run's set-aside originals are restored first;
      * `--measurements-dir` moves the store, a run's own folder sits beside
        its file without being read as a run, and the default comes back.

--- SCRIPT ---
"""

# Standard library
import math
import random
from typing import Callable, List, Tuple

# Current package
from . import (
    comparison,
    host_logs,
    log_tokens,
    measurement,
    reporting,
    shot_controls,
    statistics,
    window_capture,
)
from .processes import TimedLine
from .startup_timeline import capture_startup_metrics, module_timings


def _metric(identifier: str, samples: List[float], better: str = "lower", unit: str = "ms") -> dict:
    """A metric document with `samples`, summarized like a stored one."""
    return {
        "id": identifier,
        "label": identifier,
        "group": "",
        "unit": unit,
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
    assert summary["percentile_95"] == 4.8 and summary["percentile_99"] == 4.96, summary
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
    # A change below the unit's absolute floor stays unchanged, in both directions.
    micro = [0.001 + index * 1e-7 for index in range(10)]
    doubled_micro = [value * 2 for value in micro]
    floor_lower = comparison.compare_metric(_metric("a", doubled_micro), _metric("a", micro))
    assert floor_lower["verdict"] == "unchanged", floor_lower
    floor_improved = comparison.compare_metric(_metric("a", micro), _metric("a", doubled_micro))
    assert floor_improved["verdict"] == "unchanged", floor_improved
    small_ratio = [0.1 + index * 1e-5 for index in range(10)]
    larger_ratio = [value * 1.04 for value in small_ratio]
    floor_higher = comparison.compare_metric(
        _metric("a", larger_ratio, "higher", "ratio"), _metric("a", small_ratio, "higher", "ratio")
    )
    assert floor_higher["verdict"] == "unchanged", floor_higher
    # The same 100% shift at 1 ms to 2 ms is over the floor and still regresses.
    milliseconds = [1.0 + index * 1e-3 for index in range(10)]
    doubled_milliseconds = [value * 2 for value in milliseconds]
    real_regression = comparison.compare_metric(
        _metric("a", doubled_milliseconds), _metric("a", milliseconds)
    )
    assert real_regression["verdict"] == "regressed", real_regression
    assert comparison.compare_metric(_metric("a", base), None)["verdict"] == "only_current"
    # A comparison across two scope levels warns; one within a level does not.
    standard = {"benchmark": "x", "parameters": {"scope_profiling": "standard"}, "metrics": []}
    off = {"benchmark": "x", "parameters": {"scope_profiling": "off"}, "metrics": []}
    assert comparison.compare_documents(standard, off)["level_warning"]
    assert comparison.compare_documents(standard, dict(standard))["level_warning"] is None
    # A comparison across two timing sources warns; one within a source does not.
    log_run = {"benchmark": "x", "parameters": {"timing_source": "log"}, "metrics": []}
    capture_run = {"benchmark": "x", "parameters": {"timing_source": "capture"}, "metrics": []}
    assert comparison.compare_documents(capture_run, log_run)["timing_source_warning"]
    assert comparison.compare_documents(capture_run, dict(capture_run))["timing_source_warning"] is None


def check_parsers() -> None:
    """The host lines the parsers were written against."""
    reload_lines = [
        "[11:46:27:964] INFO  engine::hot_reload  Hot reload finished - Success",
        "│ duration=1.04s (build=1040ms, stage=1.0ms, load=1.3ms, init=0.2ms, migrate=0.1ms)",
        "│ size=4.0MB",
        "│ module=pill_spline",
        "│ kind=module hot reload",
        "│ number=1",
        "│ duration=0.39s (build=380ms, stage=1.0ms, load=1.0ms, init=0.0ms, migrate=0.0ms)",
        "│ size=2.4MB",
        "│ module=host_project_native",
        "│ kind=module hot reload",
        "│ number=2",
        "│ total duration=3.52s",
    ]
    events = host_logs.parse_hot_reload_blocks(reload_lines)
    assert [event["module"] for event in events] == ["pill_spline", "host_project_native"], events
    assert events[0]["outcome"] == "success"
    assert events[0]["kind"] == "module hot reload"
    assert events[0]["number"] == 1
    assert events[0]["duration_ms"] == 1040.0
    assert (
        events[0]["build_ms"],
        events[0]["stage_ms"],
        events[0]["load_ms"],
        events[0]["init_ms"],
        events[0]["migrate_ms"],
    ) == (1040.0, 1.0, 1.3, 0.2, 0.1), events[0]
    assert events[1]["transaction_ms"] == 3520.0
    failed_events = host_logs.parse_hot_reload_blocks(
        [
            "Hot reload finished - Failure",
            "│ duration=0.44s (build=430ms, stage=3.0ms, load=1.0ms, init=0.3ms, migrate=0.0ms)",
            "│ size=2.4MB",
            "│ module=pill_editor_shell::shell::common::rows::row_in",
            "│ kind=function hot reload",
            "│ number=10",
            "│ route=prologue",
            "│ copies=7",
        ]
    )
    assert failed_events == [
        {
            "outcome": "failure",
            "duration_ms": 440.0,
            "build_ms": 430.0,
            "stage_ms": 3.0,
            "load_ms": 1.0,
            "init_ms": 0.3,
            "migrate_ms": 0.0,
            "size": "2.4MB",
            "module": "pill_editor_shell::shell::common::rows::row_in",
            "kind": "function hot reload",
            "number": 10,
            "route": "prologue",
            "copies": 7,
        }
    ], failed_events
    assert [event for event in host_logs.parse_hot_reload_blocks(["Heartbeat | fps=60 entity_count=3"])] == []
    crates = host_logs.parse_crates_rebuilt("    crates rebuilt by cargo: pill_spline 370ms | host_module_pill_spline 1.22s")
    assert crates == [("pill_spline", 370.0), ("host_module_pill_spline", 1220.0)], crates
    assert host_logs.parse_duration_milliseconds("1m 2s") == 62000.0
    table = [
        "│ elapsed: 2.99s    builds: 2    reloads: 0",
        "│ host RSS 85.6MB (peak 88.0MB)    cargo child peak RSS 12.1MB",
        "│ ",
        "│ module          kind       build  stage      load     init   size  imports",
        "│ ──────────────────────────────────────",
        "│ startup batch   extension  1.88s      -         -        -      -        -",
        "│ pill_rendering  extension      -  2.4ms     1.1ms    1.7ms  4.0MB       11",
        "│ ecs_performance_rust      project        -  7.3ms  1389.4ms  952.0ms  4.5MB       13",
        "│ total                      1.88s  9.7ms  1390.5ms  953.8ms  8.4MB",
        "[23:53:37:119] INFO  engine::engine  Entering project loop.",
    ]
    assert host_logs.parse_surface_size(
        "INFO  engine::rendering  attaching the engine renderer to the window surface | width=1280 height=720"
    ) == (1280, 720)
    analytics = host_logs.parse_startup_analytics(table)
    assert analytics is not None
    assert analytics["elapsed_ms"] == 2990.0 and analytics["host_rss_megabytes"] == 85.6
    names = [row["name"] for row in analytics["modules"]]
    assert names == ["startup batch", "pill_rendering", "ecs_performance_rust"], names
    assert analytics["modules"][2]["load_ms"] == 1389.4


def check_capture_startup_metrics() -> None:
    """The host's startup metrics are read from a capture export by name and label."""
    import json
    import tempfile
    from pathlib import Path

    records = [
        {"kind": "header", "format": "pill-capture", "version": 3, "pid": 1, "source": "export"},
        {"kind": "metric", "id": 0, "name": "host.startup.phase_ms", "type": "histogram", "unit": "ms", "label": "phase"},
        {"kind": "metric", "id": 1, "name": "host.module.prepare_ms", "type": "histogram", "unit": "ms", "label": "module"},
        {"kind": "metric", "id": 2, "name": "host.module.register_ms", "type": "histogram", "unit": "ms", "label": "module"},
        {"kind": "metric", "id": 3, "name": "host.memory.rss_mb", "type": "gauge", "unit": "none"},
        {
            "kind": "frame",
            "n": 0,
            "t_ns": 1,
            "values": [[0, "engine_welcome", 1.5], [0, "startup_build", 2.0], [1, "proj", 10.0], [2, "proj", 3.0]],
            "scope_totals": [],
        },
        {"kind": "frame", "n": 1, "t_ns": 2, "values": [[3, 85.5]], "scope_totals": []},
    ]
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "capture.jsonl"
        path.write_text("\n".join(json.dumps(record) for record in records) + "\n", encoding="utf-8")
        capture = capture_startup_metrics(path)
    assert capture is not None
    assert capture["phases"] == {"engine_welcome": 1.5, "startup_build": 2.0}, capture["phases"]
    assert capture["modules"]["proj"]["prepare"] == 10.0, capture["modules"]
    assert capture["modules"]["proj"]["register"] == 3.0, capture["modules"]
    assert capture["rss_mb"] == 85.5, capture["rss_mb"]


def check_module_timings() -> None:
    """A two-module startup splits into prepare, register and settle."""
    texts: List[Tuple[float, str]] = [
        (100.0, 'module build started | step=1 steps=2 module="pill_rendering"'),
        (380.0, 'module DLL loaded successfully | module="pill_rendering" abi_version=1'),
        (390.0, 'loadable artifact loaded | module="pill_rendering" owner=1 kind="extension"'),
        (420.0, 'watching for source changes | module="pill_rendering" watch_directory=x'),
        (430.0, 'module build started | step=2 steps=2 module="ecs_performance_rust"'),
        (2100.0, 'module DLL loaded successfully | module="ecs_performance_rust" abi_version=1'),
        (3000.0, 'watching for source changes | module="ecs_performance_rust" watch_directory=y'),
        (3010.0, "Entering project loop. Edit ..."),
    ]
    lines = [TimedLine(index, seconds / 1000.0, text) for index, (seconds, text) in enumerate(texts)]
    timings = module_timings(lines)
    assert [timing.module for timing in timings] == ["pill_rendering", "ecs_performance_rust"]
    first, second = timings
    assert math.isclose(first.ended - first.started, 330.0) and math.isclose(first.registered, 390.0)
    assert math.isclose(second.registered, 3000.0) and math.isclose(second.ended, 3010.0)


def check_log_tokens() -> None:
    """A ledger counts the launches each token appeared in, and names the ones that did not."""
    texts = [
        (100.0, 'module build started | step=1 steps=2 module="pill_rendering"'),
        (380.0, 'module DLL loaded successfully | module="pill_rendering" abi_version=1'),
        (390.0, "loadable artifact loaded | module=\"pill_rendering\" owner=1 kind=\"extension\""),
    ]
    lines = [TimedLine(index, seconds / 1000.0, text) for index, (seconds, text) in enumerate(texts)]
    tokens = [
        log_tokens.LogToken("build", "the build step", log_tokens.re.compile(r"module build started")),
        log_tokens.LogToken("registered", "the registration", log_tokens.re.compile("loadable artifact loaded|watching for source changes")),
        log_tokens.LogToken("analytics", "the analytics table", "BUILD / LINK / HOT-RELOAD ANALYTICS"),
    ]
    ledger = log_tokens.LogTokenLedger()
    assert [token.identifier for token in ledger.check(lines, tokens)] == ["analytics"]
    assert [token.identifier for token in ledger.check(lines, tokens)] == ["analytics"]
    assert [token.identifier for token in ledger.missing()] == ["analytics"]

    recorder = measurement.MeasurementRecorder()
    recorder.add_sample("phase", 10.0, label="phase", unit="ms")
    ledger.commit(recorder)
    document = {"metrics": recorder.metrics_document(), "attachments": recorder.attachments}
    missing_metric = next(metric for metric in document["metrics"] if metric["id"] == "log_tokens.missing")
    assert missing_metric["samples"] == [1.0, 1.0], missing_metric["samples"]
    report = document["attachments"]["log_tokens"]
    assert report["declared"] == 3 and [token["id"] for token in report["missing"]] == ["analytics"]
    assert report["missing"][0]["launches_missing"] == 2

    # The report says so plainly, and a clean ledger says the contract held.
    text = reporting.render_log_tokens(report)
    assert "2 of 3 matched" in text and "the analytics table" in text, text
    complete = lines + [TimedLine(3, 0.5, "BUILD / LINK / HOT-RELOAD ANALYTICS | startup")]
    clean = log_tokens.LogTokenLedger()
    clean.check(complete, tokens)
    clean.check(complete, tokens)
    assert clean.missing() == [], [token.identifier for token in clean.missing()]
    assert reporting.render_log_tokens(clean.attachment()).startswith("  log tokens: 3 of 3 matched")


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

    from .metrics_export import (
        FRAME_CAPTURE_CHANNELS,
        RENDER_GRAPH_DETAIL_CHANNEL,
        MetricsExportReader,
        add_render_graph_detail_channel,
    )
    from .processes import BenchmarkFailure

    with_graph = add_render_graph_detail_channel(FRAME_CAPTURE_CHANNELS)
    assert with_graph.count(RENDER_GRAPH_DETAIL_CHANNEL) == 1, with_graph
    assert add_render_graph_detail_channel(with_graph) == with_graph, with_graph
    assert "gpu_render_graph" in with_graph.split(","), with_graph

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "capture.jsonl"
        path.write_text(
            '{"kind":"header","format":"pill-capture","version":3,"pid":1,"source":"export"}\n'
            '{"kind":"channel","name":"frame_time","state":"gathered"}\n'
            '{"kind":"metric","id":6,"name":"engine.frame_time_ms","type":"histogram","unit":"ms",'
            '"description":"Frontend frame time","channel":"frame_time"}\n'
            '{"kind":"metric","id":1,"name":"ecs.entities","type":"gauge","unit":"count",'
            '"description":"Entities in the world","channel":"entity_count"}\n'
            '{"kind":"metric","id":5,"name":"renderer.gpu_pass_ms","type":"histogram","unit":"ms",'
            '"description":"GPU time per pass","label":"pass","channel":"gpu_pass_times"}\n'
            '{"kind":"frame","n":10,"t_ns":250000,"values":[[6,16.5],[1,3],[5,"opaque",0.35]],'
            '"scope_totals":[]}\n'
            '{"kind":"frame","n":11,"t_ns":250',
            encoding="utf-8",
        )
        reader = MetricsExportReader(path)
        first = reader.read_new()
        assert first.histogram("engine.frame_time_ms") == [16.5], first.records
        assert first.gauge("ecs.entities") == 3.0
        assert first.gauge_by_frame("ecs.entities") == {10: 3.0}
        assert first.histogram_by_frame("renderer.gpu_pass_ms{pass=opaque}") == {10: 0.35}
        assert "ecs.entities" in first.metric_names()
        # The half-written frame waits until its newline arrives.
        with path.open("a", encoding="utf-8") as handle:
            handle.write(
                '500,"values":[[6,17.0],[5,"opaque",0.5]],'
                '"scope_totals":[[1,2.0,1.0,1],[2,0.5,0.5,2]]}\n'
                '{"kind":"late_values","n":10,"values":[[5,"shadow",0.42]]}\n'
                '{"kind":"call_site","id":2,"name":"frame","function":"run","file":"src/lib.rs",'
                '"line":20,"lane":"coarse"}\n'
                '{"kind":"thread","id":0,"name":"main","root":"frame"}\n'
                '{"kind":"scope_node","node":1,"parent":0,"call_site":2}\n'
                '{"kind":"scope_node","node":2,"parent":1,"call_site":2}\n'
                '{"kind":"scope_batch","n":11,"th":0,"t0":100,"s":[1,2],"node":[1,2],"p":[0,1],"b":[0,100],"e":[800,500]}\n'
            )
        second = reader.read_new()
        assert second.histogram("engine.frame_time_ms") == [17.0], second.records
        assert second.histogram_by_frame("engine.frame_time_ms") == {11: 17.0}
        # A late value merges into the frame it names, even one from the
        # previous window, and a labelled metric carries its label key.
        assert second.histogram_by_frame("renderer.gpu_pass_ms{pass=shadow}") == {10: 0.42}
        assert second.scope_samples(1) == [(2.0, 1.0, 1)], second.scope_samples(1)
        nodes = {node["node"]: node for node in second.scope_nodes()}
        assert nodes[1]["name"] == "frame" and nodes[1]["root"] == "frame", nodes
        assert nodes[2]["parent"] == 1 and nodes[2]["name"] == "frame", nodes
        assert reader.read_new().records == []
        # Older capture formats are refused rather than misread, naming the version.
        old_path = Path(directory) / "old.jsonl"
        old_path.write_text('{"format":"pill-metrics","version":1,"pid":1}\n', encoding="utf-8")
        try:
            MetricsExportReader(old_path).read_new()
        except BenchmarkFailure as error:
            assert "version 1" in str(error), str(error)
        else:
            raise AssertionError("a pill-metrics export was accepted")
        v2_path = Path(directory) / "v2.jsonl"
        v2_path.write_text(
            '{"kind":"header","format":"pill-capture","version":2,"pid":1,"source":"export"}\n', encoding="utf-8"
        )
        try:
            MetricsExportReader(v2_path).read_new()
        except BenchmarkFailure as error:
            assert "version 2" in str(error), str(error)
        else:
            raise AssertionError("a pill-capture version 2 export was accepted")


def check_sample_capture() -> None:
    """The checked-in sample capture reads through the PillMark reader."""
    from pathlib import Path

    from .metrics_export import MetricsExportReader

    sample = Path(__file__).resolve().parents[1] / "sample_capture.jsonl"
    window = MetricsExportReader(sample).read_new()
    assert window.histogram("engine.frame_time_ms") == [16.5], window.records
    assert window.gauge_by_frame("ecs.entities") == {12: 256.0}
    assert window.histogram_by_frame("renderer.gpu_pass_ms{pass=opaque}") == {12: 0.35}
    assert window.histogram_by_frame("renderer.gpu_pass_ms{pass=shadow}") == {10: 0.42}
    assert window.scope_samples(1) == [(0.8, 0.4, 1)], window.scope_samples(1)
    assert window.dropped_by_frame() == {12: 4}, window.dropped_by_frame()
    nodes = {node["node"]: node for node in window.scope_nodes()}
    assert nodes[1]["name"] == "frame" and nodes[1]["root"] == "frame", nodes
    assert nodes[2]["name"] == "physics" and nodes[2]["parent"] == 1, nodes
    assert nodes[2]["color"] == 16711680, nodes
    assert window.scope_texts() == {(12, 0, 2): "bodies=64"}, window.scope_texts()
    assert "ecs.entities" in window.metric_names()


def check_scope_tree_breakdowns() -> None:
    """A tree breakdown's phases, its own work included, add up to its total."""
    from .measurement import MeasurementRecorder

    recorder = MeasurementRecorder()
    recorder.add_sample("node.total", 10.0, label="node (inclusive)", unit="ms", better="lower")
    recorder.add_sample("node.child", 6.0, label="child", unit="ms", better="lower")
    recorder.add_sample("node.self", 4.0, label="node (own work)", unit="ms", better="lower")
    recorder.breakdown(
        "node",
        "node",
        ["node.child", "node.self"],
        total_metric_identifier="node.total",
        tree=True,
    )
    documents = recorder.metrics_document()
    breakdowns = recorder.breakdowns_document([document["id"] for document in documents])
    tree = next(breakdown for breakdown in breakdowns if breakdown["id"] == "node")
    assert tree["tree"] is True, tree
    phases = [document["summary"]["median"] for document in documents if document["id"] in tree["metric_ids"]]
    total = next(document["summary"]["median"] for document in documents if document["id"] == "node.total")
    assert abs(sum(phases) - total) < 1e-9, (phases, total)


def check_report_tree_rows() -> None:
    """The shared tree lists total-headed phases, parent-headed sections and orphan roots in order."""
    from . import reporting

    metrics = [
        {"id": identifier, "label": identifier, "unit": "ms"}
        for identifier in ("total", "a", "b", "parent", "child", "orphan", "sectioned")
    ]
    document = {
        "metrics": metrics,
        "breakdowns": [
            {"id": "total_parts", "label": "Total parts", "total_metric_id": "total", "metric_ids": ["a", "b"]},
            {"id": "parent_section", "label": "Parent section", "parent_metric_id": "parent", "metric_ids": ["child"]},
            {
                "id": "orphan_section",
                "label": "Orphan section",
                "parent_metric_id": "missing",
                "metric_ids": ["sectioned"],
            },
        ],
    }
    expected = [
        ("total", "metric", 0),
        ("a", "metric", 1),
        ("b", "metric", 1),
        ("parent", "metric", 0),
        ("section:parent_section", "section", 1),
        ("child", "metric", 2),
        ("orphan", "metric", 0),
        ("section:orphan_section", "section", 0),
        ("sectioned", "metric", 1),
    ]
    actual = [(row["id"], row["kind"], row["depth"]) for row in reporting.tree_rows(document)]
    assert actual == expected, actual


def check_cargo_timings() -> None:
    """A timings report reads into units, kinds, a critical path and per-kind sums."""
    from pathlib import Path

    from .cargo_timings import CrateCatalogue, parse_report_text, record_build

    # Four units in the shape cargo 1.100 writes: `serde` unblocks the bundle's
    # build script, whose run unblocks the bundle, which unblocks the binary.
    html = (
        "<table><tr><td>Targets:</td><td>pill_standalone 0.1.0 ( pill_standalone \"bin\")</td></tr>"
        "<tr><td>Profile:</td><td>release</td></tr><tr><td>Dirty units:</td><td>5</td></tr>"
        "<tr><td>Max concurrency:</td><td>4 (jobs=4 ncpu=4)</td></tr>"
        "<tr><td>Total time:</td><td>9.5s</td></tr></table>\n"
        "<script>\nconst DURATION = 10;\nconst UNIT_DATA = [\n"
        '{"i": 0, "name": "serde", "version": "1.0.0", "mode": "todo", "target": "", "start": 0.0,'
        ' "duration": 2.0, "unblocked_units": [1], "unblocked_rmeta_units": []},\n'
        '{"i": 1, "name": "pill_shipping_bundle", "version": "0.1.0", "mode": "todo", "target": " build-script",'
        ' "start": 2.0, "duration": 0.5, "unblocked_units": [2], "unblocked_rmeta_units": []},\n'
        '{"i": 2, "name": "pill_shipping_bundle", "version": "0.1.0", "mode": "run-custom-build",'
        ' "target": " build-script (run)", "start": 2.5, "duration": 3.0, "unblocked_units": [3],'
        ' "unblocked_rmeta_units": []},\n'
        '{"i": 3, "name": "pill_shipping_bundle", "version": "0.1.0", "mode": "todo", "target": "", "start": 5.5,'
        ' "duration": 1.0, "unblocked_units": [4], "unblocked_rmeta_units": []},\n'
        '{"i": 4, "name": "pill_standalone", "version": "0.1.0", "mode": "todo",'
        ' "target": " pill_standalone \\"bin\\"", "start": 6.5, "duration": 3.0, "unblocked_units": [],'
        ' "unblocked_rmeta_units": []},\n'
        '{"i": 5, "name": "pill_physics", "version": "0.1.0", "mode": "todo", "target": "", "start": 0.0,'
        ' "duration": 4.0, "unblocked_units": [], "unblocked_rmeta_units": []}\n'
        "];\n</script>\n"
    )
    report = parse_report_text(html, Path("cargo-timing-fixture.html"))
    assert math.isclose(report.wall_seconds, 9.5) and report.dirty_unit_count == 5, report
    assert report.target_packages() == ["pill_standalone"], report.target_packages()
    names = [unit.display_name for unit in report.units]
    assert names == [
        "serde",
        "pill_shipping_bundle (build script)",
        "pill_shipping_bundle (build script run)",
        "pill_shipping_bundle",
        "pill_standalone (bin)",
        "pill_physics",
    ], names
    assert math.isclose(report.summed_unit_seconds, 13.5)
    chain = [unit.display_name for unit in report.critical_chain()]
    assert chain == names[:5], chain

    catalogue = CrateCatalogue(module_crates=["pill_shipping_bundle", "pill_physics"], engine_crates=["pill_standalone"])
    assert catalogue.category("host_module_pill_audio") == "modules"
    assert catalogue.category("serde") == "external" and catalogue.category("pill_standalone") == "engine"
    recorder = measurement.MeasurementRecorder()
    summary = record_build(recorder, report, "cold_cargo", "cold cargo build", catalogue)
    samples = {metric["id"]: metric["samples"][0] for metric in recorder.metrics_document()}
    assert samples["cold_cargo.wall"] == 9500.0 and samples["cold_cargo.unit_time"] == 13500.0, samples
    assert samples["cold_cargo.unit_time.modules"] == 8500.0, samples
    assert samples["cold_cargo.unit_time.engine"] == 3000.0 and samples["cold_cargo.unit_time.external"] == 2000.0
    assert samples["cold_cargo.modules.pill_shipping_bundle_build_script_run"] == 3000.0, samples
    assert samples["cold_cargo.external.serde_1_0_0"] == 2000.0, samples
    assert recorder.attachments["builds"]["cold_cargo"][0] is summary
    assert [entry["unit"] for entry in summary["critical_chain"]] == chain

    # A crate compiled twice (for a proc macro and for the target) is one
    # entry with both copies; a no-op build records its totals and nothing else.
    from .cargo_timings import CompiledUnit, TimingsReport, copies_label, merged_units

    twice = TimingsReport(Path("twice.html"), "", "dev", 6.0, 2, "", [
        CompiledUnit(0, "syn", "3.0.5", "lib", 0.0, 2.0, ()),
        CompiledUnit(1, "syn", "3.0.5", "lib", 0.5, 3.0, ()),
    ])
    merged = merged_units(twice.units)
    assert len(merged) == 1 and merged[0][1] == 2 and math.isclose(merged[0][0].duration_seconds, 5.0), merged
    assert copies_label("syn 3.0.5", 2) == "syn 3.0.5 (2 copies)"
    recorder = measurement.MeasurementRecorder()
    record_build(recorder, twice, "build", "build", catalogue)
    documents = {metric["id"]: metric for metric in recorder.metrics_document()}
    syn = documents["build.external.syn_3_0_5"]
    assert syn["samples"] == [5000.0] and syn["label"] == "syn 3.0.5 (2 copies)", syn
    recorder = measurement.MeasurementRecorder()
    record_build(recorder, TimingsReport(Path("noop.html"), "", "dev", 0.2, 0, ""), "warm", "warm", catalogue)
    assert [metric["id"] for metric in recorder.metrics_document()] == ["warm.wall", "warm.unit_time", "warm.units"]


def check_cold_build_directories() -> None:
    """Directories go aside and come back; an interrupted run's originals are restored first."""
    import tempfile
    from pathlib import Path

    from .build_caches import SET_ASIDE_SUFFIX, ColdBuildDirectories

    with tempfile.TemporaryDirectory() as root:
        build = Path(root) / "debug"
        missing = Path(root) / "hot"
        (build / "deps").mkdir(parents=True)
        (build / "deps" / "original.rlib").write_text("original", encoding="utf-8")
        with ColdBuildDirectories([build, missing], log=lambda message: None) as directories:
            assert not build.exists() and not missing.exists()
            (build / "fresh.rlib").parent.mkdir(parents=True)
            (build / "fresh.rlib").write_text("fresh", encoding="utf-8")
            missing.mkdir()
            directories.clear()
            assert not build.exists() and not missing.exists()
            build.mkdir()
        assert (build / "deps" / "original.rlib").read_text(encoding="utf-8") == "original"
        assert not missing.exists() and not (Path(root) / ("debug" + SET_ASIDE_SUFFIX)).exists()

        # A run that died leaves its set-aside folder; the next one puts it back.
        build.rename(Path(root) / ("debug" + SET_ASIDE_SUFFIX))
        build.mkdir()
        (build / "built_after_the_crash.rlib").write_text("cache", encoding="utf-8")
        with ColdBuildDirectories([build], log=lambda message: None):
            assert not build.exists()
        assert (build / "deps" / "original.rlib").is_file()
        assert not (build / "built_after_the_crash.rlib").exists()


def check_measurements_directory_option() -> None:
    """`--measurements-dir` moves the store, and a run's own folder sits beside its file."""
    import tempfile
    from pathlib import Path

    from . import locations, runner, storage

    definition = runner.BenchmarkDefinition(name="self_test", title="Self test", description="", run=lambda context: None)
    with tempfile.TemporaryDirectory() as directory:
        arguments = runner.build_parser(definition).parse_args(["--measurements-dir", directory])
        locations.use_measurements_root(arguments.measurements_dir)
        try:
            store = Path(directory).resolve()
            assert locations.measurements_root() == store and not locations.measurements_root_is_default()
            context = runner.BenchmarkContext(definition, arguments, "self_test_2026-01-01_00-00-00")
            output = context.output_directory()
            assert output == store / "self_test" / "self_test_2026-01-01_00-00-00", output
            (output / "report.html").write_text("<html></html>", encoding="utf-8")
            # A run's folder is not a run: the listing reads the JSON files only.
            assert storage.list_runs("self_test") == ({}, [])
            context.discard_output_directory()
            assert not output.exists() and not output.parent.exists(), "a discarded run left its folders"
        finally:
            locations.use_measurements_root(None)
    assert locations.measurements_root() == locations.DEFAULT_MEASUREMENTS_ROOT
    assert locations.measurements_root_is_default()


def check_window_capture() -> None:
    """The capture metrics and PNG codec: flat is noise-free, a pattern is not, a PNG round-trips."""
    import tempfile

    width, height = 24, 16
    region = (0.0, 0.0, 1.0, 1.0)
    flat = window_capture.Frame(width, height, bytes([120] * (width * height * 3)))
    assert window_capture.noise(flat, region) == 0.0, window_capture.noise(flat, region)
    assert abs(window_capture.mean_luma(flat, (0.25, 0.25, 0.75, 0.75)) - 120.0) < 1e-4
    # A frame of one flat colour - black, white or any other - has no picture in it.
    assert window_capture.is_blank(flat)
    assert window_capture.is_blank(window_capture.Frame(width, height, bytes(width * height * 3)))
    assert window_capture.is_blank(window_capture.Frame(width, height, bytes([255] * (width * height * 3))))
    assert not window_capture.frames_differ(flat, flat)
    assert window_capture.frames_differ(flat, window_capture.Frame(width, height, bytes([130] * (width * height * 3))), threshold=2)

    # A 2x2 chequer of 100 and 140 has a high-pass residual at every pixel.
    chequer = bytearray(width * height * 3)
    for y in range(height):
        for x in range(width):
            value = 100 if ((x // 2) + (y // 2)) % 2 == 0 else 140
            index = (y * width + x) * 3
            chequer[index : index + 3] = bytes((value, value, value))
    patterned = window_capture.Frame(width, height, bytes(chequer))
    assert not window_capture.is_blank(patterned)
    assert window_capture.noise(patterned, region) > 5.0, window_capture.noise(patterned, region)

    # Flicker: identical frames are steady, a changing pixel flickers.
    assert window_capture.flicker([flat, flat], region) == 0.0
    changed = window_capture.Frame(width, height, bytes([120] * (width * height * 3 - 3) + [180, 180, 180]))
    flicker = window_capture.flicker([flat, changed], region)
    assert flicker > 0.0, flicker

    # Region bounds clamp to the frame and always cover at least one pixel.
    assert window_capture.region_bounds(width, height, (0.0, 0.0, 0.5, 0.5)) == (0, 0, 12, 8)
    assert window_capture.region_bounds(width, height, (1.0, 1.0, 1.0, 1.0)) == (23, 15, 24, 16)

    # A PNG round-trips the frame byte for byte.
    with tempfile.TemporaryDirectory() as directory:
        path = f"{directory}/capture.png"
        window_capture.write_png(path, patterned)
        restored = window_capture.read_png(path)
    assert (restored.width, restored.height) == (width, height)
    assert restored.rgb == patterned.rgb, "the PNG codec changed a pixel"
    # A blank frame is the one thing the capture refuses to measure.
    blank = window_capture.Frame(width, height, bytes(width * height * 3))
    assert window_capture.is_blank(blank)
    assert window_capture.mean_luma(blank, region) == 0.0

    # A fixed edge or sparkle outlier is trimmed from the robust noise metric.
    sample_plane = [100.0] * (width * height)
    sample_plane[0] = 100.1
    sample_plane[1] = 99.9
    sample_plane[2] = 200.0
    raw_std = window_capture.region_std(sample_plane, width, height, region)
    trimmed = window_capture.region_trimmed_std(sample_plane, width, height, region)
    assert raw_std > 4.0, raw_std
    assert trimmed < 0.2, trimmed

    # A dark-to-bright step has a finite 10-90% transition width; a flat plane none.
    step_plane = [40.0 if x < width // 2 else 180.0 for y in range(height) for x in range(width)]
    step_width = window_capture.transition_width_10_90(
        step_plane, width, height, (0.1, 0.5), (1.0, 0.0), float(width)
    )
    assert step_width is not None and 0.0 < step_width < 10.0, step_width
    assert (
        window_capture.transition_width_10_90(
            sample_plane, 8, 8, (0.0, 0.5), (1.0, 0.0), 7.0
        )
        is None
    )


def check_shot_controls() -> None:
    """Setting arguments parse into Rust values and patch only the named constants."""
    overrides = shot_controls.parse_setting_overrides(
        ["sun_angular_radius_degrees=0", "shadow_lights_per_frame=1", "temporal_feedback=0.25"]
    )
    assert overrides == {
        "sun_angular_radius_degrees": "0.0",
        "shadow_lights_per_frame": "1",
        "temporal_feedback": "0.25",
    }, overrides
    for bad in ("sun_angular_radius_degrees", "nope=1", "shadow_lights_per_frame=1.5", "ray_bias=nan"):
        try:
            shot_controls.parse_setting_overrides([bad])
        except ValueError:
            continue
        raise AssertionError(f"{bad!r} should have been refused")
    source = (
        "pub(crate) const RAY_TRACING_SETTINGS: RayTracingSettings = RayTracingSettings {\n"
        "    sun_angular_radius_degrees: 0.5,\n"
        "    shadow_lights_per_frame: 4,\n"
        "    temporal_feedback: 0.1,\n"
        "};\n"
        "pub(crate) const SLOW_PAN_RADIANS_PER_SECOND: f32 = 0.0;\n"
    )
    patched = shot_controls.patch_source(source, overrides, slow_pan_speed=0.25)
    assert "sun_angular_radius_degrees: 0.0," in patched, patched
    assert "shadow_lights_per_frame: 1," in patched, patched
    assert "temporal_feedback: 0.25," in patched, patched
    assert "SLOW_PAN_RADIANS_PER_SECOND: f32 = 0.25;" in patched, patched
    try:
        shot_controls.patch_source(source, {"ray_bias": "1.0"})
    except ValueError:
        pass
    else:
        raise AssertionError("a missing control line should be refused")
def check_viewer_static_files() -> None:
    """Every local module a served viewer file imports is on the static allow-list."""
    import re

    from . import viewer_server
    from .locations import VIEWER_ROOT

    served = set(viewer_server.STATIC_FILES)
    referenced = set()
    for name in viewer_server.STATIC_FILES:
        path = VIEWER_ROOT / name
        if not path.is_file():
            raise AssertionError(f"viewer file {name} is missing")
        text = path.read_text(encoding="utf-8")
        if name.endswith(".js") or name.endswith(".mjs"):
            referenced.update(re.findall(r"""from\s+['"]\./([^'"]+)['"]""", text))
        elif name.endswith(".html"):
            for source in re.findall(r"""src=['"]([^'"]+\.js)['"]""", text):
                referenced.add(source.lstrip("./"))
    missing = sorted(referenced - served)
    assert not missing, f"viewer modules missing from STATIC_FILES: {missing}"


def check_viewer_server() -> None:
    """The viewer server: routes, security, jobs, output offsets and relay exit."""
    import http.client
    import json
    import socket
    import sys
    import tempfile
    import threading
    import time
    from pathlib import Path
    from urllib.parse import quote

    from . import viewer_api, viewer_jobs, viewer_server

    previous_jobs = viewer_server.ViewerRequestHandler.jobs
    viewer_server.ViewerRequestHandler.jobs = viewer_jobs.JobRegistry()
    server = viewer_server.ViewerHTTPServer(("127.0.0.1", 0), viewer_server.ViewerRequestHandler)
    port = server.server_address[1]
    server_thread = threading.Thread(target=server.serve_forever, daemon=True)
    server_thread.start()

    def request(method: str, path: str, body: bytes = b"", headers: dict = None) -> Tuple[int, dict, bytes]:
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            connection.request(method, path, body=body, headers=headers or {})
            response = connection.getresponse()
            return response.status, dict(response.getheaders()), response.read()
        finally:
            connection.close()

    try:
        status, _, body = request("GET", "/")
        assert status == 200 and b"PillMark" in body, (status, body[:80])
        status, _, body = request("GET", "/api/catalog")
        assert status == 200 and "benchmarks" in json.loads(body), (status, body[:80])
        status, _, body = request("GET", "/render-graph")
        assert status == 200 and b"render-graph-popout.js" in body, (status, body[:80])
        status, _, body = request("GET", "/api/viewer-version")
        versions = json.loads(body)["files"]
        for name in ("render-graph.js", "render-graph.html", "render-graph-popout.js"):
            assert name in versions, (name, versions)

        # Security: text/plain POST and a foreign Origin or Host are refused.
        status, _, _ = request("POST", "/api/jobs", b'{"benchmark":"x"}', {"Content-Type": "text/plain"})
        assert status == 415, status
        status, _, _ = request(
            "POST",
            "/api/jobs",
            b'{"benchmark":"x"}',
            {"Content-Type": "application/json", "Origin": "https://evil.example"},
        )
        assert status == 403, status
        status, _, _ = request("GET", "/api/catalog", headers={"Host": "evil.example"})
        assert status == 403, status
        status, _, body = request(
            "POST",
            "/api/jobs",
            b'{"benchmark":"does_not_exist","arguments":""}',
            {"Content-Type": "application/json"},
        )
        assert status == 400 and "error" in json.loads(body), (status, body[:80])

        # A finished job keeps its output and rejects bad offsets with 400.
        job = viewer_jobs.Job(
            "self_test_probe",
            [],
            command=[sys.executable, "-u", "-c", "print('hello'); print('world')"],
        )
        viewer_server.ViewerRequestHandler.jobs.track(job)
        deadline = time.time() + 5
        snapshot = {}
        while time.time() < deadline:
            status, _, body = request("GET", f"/api/jobs/{job.identifier}?offset=0")
            assert status == 200, status
            snapshot = json.loads(body)
            if snapshot["state"] != "running":
                break
            time.sleep(0.02)
        assert snapshot.get("state") == "passed", snapshot
        assert "hello" in snapshot["output"] and "world" in snapshot["output"], snapshot["output"]
        status, _, body = request("GET", f"/api/jobs/{job.identifier}?offset={snapshot['next_offset']}")
        assert status == 200 and json.loads(body)["output"] == "", body
        status, _, body = request("GET", f"/api/jobs/{job.identifier}?offset=nope")
        assert status == 400 and "error" in json.loads(body), (status, body[:80])

        # An unexpected route failure still answers JSON instead of hanging.
        original_versions = viewer_server.viewer_versions

        def broken_versions(static_files=None):
            raise RuntimeError("probe failure")

        viewer_server.viewer_versions = broken_versions
        try:
            status, _, body = request("GET", "/api/viewer-version")
        finally:
            viewer_server.viewer_versions = original_versions
        assert status == 500 and "error" in json.loads(body), (status, body[:80])

        # A disconnected client is seen while a relay is idle.
        client, peer = socket.socketpair()
        try:
            assert not viewer_server._client_disconnected(client)
            peer.close()
            deadline = time.time() + 1
            while time.time() < deadline and not viewer_server._client_disconnected(client):
                time.sleep(0.01)
            assert viewer_server._client_disconnected(client), "a closed peer was not noticed"
        finally:
            client.close()

        # A file relay stops when its page disconnects even though the file is idle.
        with tempfile.TemporaryDirectory() as directory:
            capture = Path(directory) / "capture.jsonl"
            capture.write_text('{"kind":"frame","n":0}\n', encoding="utf-8")
            before = set(threading.enumerate())
            connection = socket.create_connection(("127.0.0.1", port), timeout=3)
            connection.sendall(
                f"GET /api/live?source=file&file={quote(str(capture))}&scopes=1 HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{port}\r\n\r\n".encode("ascii")
            )
            stream = connection.makefile("rb")
            seen = b""
            deadline = time.time() + 3
            while time.time() < deadline and b'"frame"' not in seen:
                line = stream.readline()
                if not line:
                    break
                seen += line
            assert b'"frame"' in seen, seen[-200:]
            stream.close()
            connection.close()
            deadline = time.time() + 2
            lingering = []
            while time.time() < deadline:
                lingering = [thread for thread in threading.enumerate() if thread not in before and thread.is_alive()]
                if not lingering:
                    break
                time.sleep(0.02)
            assert not lingering, f"file relay kept {len(lingering)} thread(s) after the page closed"
            opened = viewer_api.opened_capture_files()
            assert any(entry["name"] == "capture.jsonl" for entry in opened), opened
            viewer_api.clear_opened_capture_files()

        # The output buffer keeps offsets and trims old text incrementally.
        original_cap = viewer_jobs.MAXIMUM_JOB_OUTPUT_CHARACTERS
        viewer_jobs.MAXIMUM_JOB_OUTPUT_CHARACTERS = 24
        try:
            trimmed = viewer_jobs.Job(
                "self_test_trim",
                [],
                command=[sys.executable, "-u", "-c", "print('line one'); print('line two'); print('line three')"],
            )
            deadline = time.time() + 5
            trimmed_snapshot = {}
            while time.time() < deadline:
                trimmed_snapshot = trimmed.snapshot(0)
                if trimmed_snapshot["state"] != "running":
                    break
                time.sleep(0.02)
            assert trimmed_snapshot["state"] == "passed", trimmed_snapshot
            assert trimmed_snapshot["next_offset"] > 0, trimmed_snapshot
            assert "line three" in trimmed_snapshot["output"], trimmed_snapshot["output"]
            assert trimmed.snapshot(trimmed_snapshot["next_offset"])["output"] == ""
        finally:
            viewer_jobs.MAXIMUM_JOB_OUTPUT_CHARACTERS = original_cap
    finally:
        server.shutdown()
        server.server_close()
        server_thread.join(timeout=2)
        viewer_server.ViewerRequestHandler.jobs = previous_jobs


def check_capture_ingest() -> None:
    """The WebSocket ingest: handshake, masked frames, ping/close, file and list."""
    import base64
    import hashlib
    import http.client
    import json
    import os
    import socket
    import struct
    import tempfile
    import threading
    import time
    from pathlib import Path
    from urllib.parse import quote

    from . import locations, viewer_api, viewer_ingest, viewer_jobs, viewer_server

    previous_jobs = viewer_server.ViewerRequestHandler.jobs
    viewer_server.ViewerRequestHandler.jobs = viewer_jobs.JobRegistry()
    original_projects_root = viewer_api.BENCHMARK_PROJECTS_ROOT
    temp_root = tempfile.TemporaryDirectory()
    root = Path(temp_root.name).resolve()
    locations.use_measurements_root(str(root))
    viewer_api.BENCHMARK_PROJECTS_ROOT = root / "projects"
    viewer_api._CAPTURE_CACHE.clear()
    ingest_directory = viewer_ingest.ingest_directory()
    before_files = set(ingest_directory.glob("*.jsonl")) if ingest_directory.is_dir() else set()
    before_threads = set(threading.enumerate())
    server = viewer_server.ViewerHTTPServer(("127.0.0.1", 0), viewer_server.ViewerRequestHandler)
    port = server.server_address[1]
    server_thread = threading.Thread(target=server.serve_forever, daemon=True)
    server_thread.start()
    created_path = None

    def make_frame(opcode: int, payload: bytes, *, fin: bool = True, masked: bool = True) -> bytes:
        header = bytearray([(0x80 if fin else 0) | opcode])
        length = len(payload)
        mask_bit = 0x80 if masked else 0
        if length < 126:
            header.append(mask_bit | length)
        elif length < 65536:
            header.append(mask_bit | 126)
            header += struct.pack(">H", length)
        else:
            header.append(mask_bit | 127)
            header += struct.pack(">Q", length)
        if masked:
            key = os.urandom(4)
            header += key
            payload = bytes(byte ^ key[index % 4] for index, byte in enumerate(payload))
        return bytes(header) + payload

    def read_http_head(connection: socket.socket) -> bytes:
        data = b""
        while b"\r\n\r\n" not in data:
            chunk = connection.recv(1)
            if not chunk:
                break
            data += chunk
        return data

    def read_frame(connection: socket.socket) -> Tuple[int, bytes]:
        def read_exactly(count: int) -> bytes:
            data = b""
            while len(data) < count:
                chunk = connection.recv(count - len(data))
                if not chunk:
                    raise AssertionError("the server closed the WebSocket")
                data += chunk
            return data

        first, second = read_exactly(2)
        length = second & 0x7F
        if length == 126:
            length = struct.unpack(">H", read_exactly(2))[0]
        elif length == 127:
            length = struct.unpack(">Q", read_exactly(8))[0]
        return first & 0x0F, read_exactly(length)

    def connect_ingest(origin, version="13"):
        connection = socket.create_connection(("127.0.0.1", port), timeout=3)
        key = base64.b64encode(os.urandom(16)).decode()
        headers = [
            "GET /api/ingest HTTP/1.1",
            f"Host: 127.0.0.1:{port}",
            "Upgrade: websocket",
            "Connection: Upgrade",
            f"Sec-WebSocket-Key: {key}",
            f"Sec-WebSocket-Version: {version}",
        ]
        if origin is not None:
            headers.append(f"Origin: {origin}")
        connection.sendall(("\r\n".join(headers) + "\r\n\r\n").encode("ascii"))
        return connection, read_http_head(connection), key

    try:
        for origin in (None, "https://evil.example"):
            connection, head, _ = connect_ingest(origin)
            try:
                assert b" 403 " in head, head
            finally:
                connection.close()

        connection, head, _ = connect_ingest("http://127.0.0.1:8000", version="12")
        try:
            assert b" 400 " in head, head
        finally:
            connection.close()

        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            connection.request(
                "GET", "/api/ingest", headers={"Origin": "http://127.0.0.1:8000"}
            )
            response = connection.getresponse()
            assert response.status == 400, response.status
            response.read()
        finally:
            connection.close()

        connection, head, _ = connect_ingest("http://127.0.0.1:8000")
        try:
            assert b" 101 " in head, head
            connection.sendall(make_frame(0x1, b"unmasked", masked=False))
            opcode, payload = read_frame(connection)
            assert opcode == 0x8 and struct.unpack(">H", payload[:2])[0] == 1002, (opcode, payload)
        finally:
            connection.close()

        connection, head, key = connect_ingest("http://127.0.0.1:8000")
        try:
            assert b" 101 " in head, head
            expected = base64.b64encode(
                hashlib.sha1((key + viewer_ingest.WEBSOCKET_GUID).encode("ascii")).digest()
            ).decode("ascii")
            assert f"Sec-WebSocket-Accept: {expected}".encode("ascii") in head, head
            connection.sendall(
                make_frame(
                    0x1,
                    b'{"kind":"header","format":"pill-capture","version":3}\n'
                    b'{"kind":"frame","n":0}\n',
                    fin=False,
                )
            )
            connection.sendall(make_frame(0x0, b'{"kind":"frame","n":1}\n'))
            connection.sendall(make_frame(0x9, b"ping"))
            opcode, payload = read_frame(connection)
            assert opcode == 0xA and payload == b"ping", (opcode, payload)
            connection.sendall(make_frame(0x8, struct.pack(">H", 1000)))
            opcode, _ = read_frame(connection)
            assert opcode == 0x8, opcode
        finally:
            connection.close()

        deadline = time.time() + 3
        while time.time() < deadline:
            created = sorted(set(ingest_directory.glob("*.jsonl")) - before_files)
            for candidate in created:
                if '"kind":"frame","n":1' in candidate.read_text(encoding="utf-8"):
                    created_path = candidate
                    break
            if created_path is not None:
                break
            time.sleep(0.02)
        assert created_path is not None, "no ingest capture file was created"
        lines = created_path.read_text(encoding="utf-8").splitlines()
        assert lines == [
            '{"kind":"header","format":"pill-capture","version":3}',
            '{"kind":"frame","n":0}',
            '{"kind":"frame","n":1}',
        ], lines

        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            connection.request("GET", "/api/captures")
            response = connection.getresponse()
            payload = json.loads(response.read())
            assert response.status == 200, response.status
            listed = [
                entry
                for entry in payload["files"]
                if entry.get("name") == created_path.name and entry.get("source") == "opened"
            ]
            assert listed, payload["files"]
        finally:
            connection.close()

        relay_socket = socket.create_connection(("127.0.0.1", port), timeout=3)
        try:
            relay_socket.sendall(
                f"GET /api/live?source=file&file={quote(str(created_path))}&scopes=0 HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{port}\r\n\r\n".encode("ascii")
            )
            relay_stream = relay_socket.makefile("rb")
            seen = b""
            deadline = time.time() + 3
            while time.time() < deadline and b'"kind":"frame","n":1' not in seen:
                line = relay_stream.readline()
                if not line:
                    break
                seen += line
            assert b'"kind":"frame","n":1' in seen, seen[-200:]
            relay_stream.close()
        finally:
            relay_socket.close()

        deadline = time.time() + 2
        while time.time() < deadline:
            lingering = [
                thread
                for thread in threading.enumerate()
                if thread not in before_threads and thread is not server_thread and thread.is_alive()
            ]
            if not lingering:
                break
            time.sleep(0.02)
        assert not lingering, f"ingest kept {len(lingering)} thread(s)"
    finally:
        server.shutdown()
        server.server_close()
        server_thread.join(timeout=2)
        if ingest_directory.is_dir():
            for path in set(ingest_directory.glob("*.jsonl")) - before_files:
                path.unlink(missing_ok=True)
        viewer_api.clear_opened_capture_files()
        viewer_api.BENCHMARK_PROJECTS_ROOT = original_projects_root
        locations.use_measurements_root(None)
        viewer_api._CAPTURE_CACHE.clear()
        temp_root.cleanup()
        viewer_server.ViewerRequestHandler.jobs = previous_jobs


def check_viewer_api() -> None:
    """The viewer API: options, captures, history and caching."""
    import http.client
    import json
    import sys
    import tempfile
    import threading
    import time
    from pathlib import Path
    from urllib.parse import quote

    from . import locations, measurement, storage, viewer_api, viewer_jobs, viewer_server

    original_cap = viewer_jobs.MAXIMUM_JOB_HISTORY
    original_projects_root = viewer_api.BENCHMARK_PROJECTS_ROOT
    original_whole_file_budget = viewer_api.MAXIMUM_WHOLE_FILE_BYTES
    previous_jobs = viewer_server.ViewerRequestHandler.jobs
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        locations.use_measurements_root(str(root))
        viewer_api._CATALOG_CACHE.clear()
        viewer_api._TREND_CACHE.clear()
        viewer_api._CAPTURE_CACHE.clear()
        viewer_api.clear_opened_capture_files()
        try:
            recorder = measurement.MeasurementRecorder()
            recorder.add_sample("frame_time", 1.0, label="frame time", unit="ms")
            run_id = "flythrough_2026-01-01_00-00-00"
            document = {
                "format": measurement.FORMAT_NAME,
                "schema_version": measurement.SCHEMA_VERSION,
                "benchmark": "flythrough",
                "run_id": run_id,
                "timestamp": "2026-01-01T00:00:00+00:00",
                "title": "Flythrough",
                "label": "baseline",
                "metrics": recorder.metrics_document(),
                "attachments": {"capture": {"files": ["ride_1.metrics.jsonl"]}},
            }
            path = storage.write_measurement(document)
            capture_folder = path.parent / path.stem
            capture_folder.mkdir(parents=True, exist_ok=True)
            (capture_folder / "ride_1.metrics.jsonl").write_text('{"kind":"frame","n":0}\n', encoding="utf-8")

            payload = viewer_api.catalog()
            flythrough = next(item for item in payload["benchmarks"] if item["name"] == "flythrough")
            assert [run["run_id"] for run in flythrough["runs"]] == [run_id], flythrough["runs"]
            assert flythrough["runs"][0]["storage_benchmark"] == "flythrough"
            options = {option["name"]: option for option in flythrough["options"]}
            assert "--ride-seconds" in options and options["--ride-seconds"]["kind"] == "number", options
            assert viewer_api._load_measurement("flythrough", run_id)["run_id"] == run_id
            assert viewer_api.trend("flythrough")["run_ids"] == [run_id]

            captures = viewer_api.capture_files("flythrough")
            assert captures["captures"], captures
            listed = captures["captures"][0]["files"]
            assert listed and listed[0]["path"].endswith("ride_1.metrics.jsonl"), listed
            run_files = [entry for entry in captures["files"] if entry["source"] == "run"]
            assert any(entry["path"].endswith("ride_1.metrics.jsonl") for entry in run_files), run_files

            # A string under attachments.capture is a broken capture record and
            # is reported as a problem, never skipped quietly.
            legacy_document = dict(document)
            legacy_document["run_id"] = "legacy_2026-01-01_00-00-01"
            legacy_document["attachments"] = {"capture": "capture.png"}
            legacy_path = storage.write_measurement(legacy_document)
            legacy_folder = legacy_path.parent / legacy_path.stem
            legacy_folder.mkdir(parents=True, exist_ok=True)
            (legacy_folder / "capture.png").write_text("image", encoding="utf-8")
            viewer_api._CAPTURE_CACHE.clear()
            legacy_captures = viewer_api.capture_files("flythrough")
            assert all(
                capture["run_id"] != legacy_document["run_id"]
                for capture in legacy_captures["captures"]
            ), legacy_captures
            assert any(
                problem["reason"] == "attachments.capture is not a capture record"
                and "legacy_2026-01-01_00-00-01" in problem["file"]
                for problem in legacy_captures["problems"]
            ), legacy_captures["problems"]
            viewer_api._CAPTURE_CACHE.clear()
            viewer_api.catalog()

            # Project .jsonl traces join the flat list; target/build trees are skipped.
            project_root = root / "projects"
            project_capture = project_root / "open_world" / "open_world_trace.jsonl"
            project_capture.parent.mkdir(parents=True)
            project_capture.write_text('{"kind":"header","format":"pill-capture","version":3}\n', encoding="utf-8")
            ignored_capture = project_root / "open_world" / "target" / "ignored.jsonl"
            ignored_capture.parent.mkdir(parents=True)
            ignored_capture.write_text('{"kind":"frame","n":0}\n', encoding="utf-8")
            viewer_api.BENCHMARK_PROJECTS_ROOT = project_root
            viewer_api._CAPTURE_CACHE.clear()
            project_payload = viewer_api.capture_files("flythrough")
            project_paths = [entry["path"] for entry in project_payload["files"]]
            assert any(entry["source"] == "project" and entry["name"] == "open_world_trace.jsonl" for entry in project_payload["files"])
            assert not any("ignored.jsonl" in path for path in project_paths), project_paths

            # Whole-file reads return the text, record the path and refuse a missing or oversized file.
            whole_capture = root / "whole_capture.jsonl"
            whole_text = '{"kind":"frame","n":1}\n'
            whole_capture.write_text(whole_text, encoding="utf-8")
            whole = viewer_api.read_capture_file(whole_capture)
            assert whole["text"] == whole_text and whole["size"] == whole_capture.stat().st_size, whole
            opened_payload = viewer_api.capture_files("flythrough")
            opened_entries = [entry for entry in opened_payload["files"] if entry.get("source") == "opened"]
            assert any(entry["path"] == viewer_api.repository_relative(whole_capture) for entry in opened_entries), opened_entries
            try:
                viewer_api.read_capture_file(root / "missing_capture.jsonl")
                raise AssertionError("a missing capture was read")
            except viewer_api.CaptureFileNotFound:
                pass
            viewer_api.MAXIMUM_WHOLE_FILE_BYTES = 4
            try:
                viewer_api.read_capture_file(whole_capture)
                raise AssertionError("an oversized capture was read")
            except viewer_api.CaptureFileTooLarge as error:
                assert "4 bytes" in str(error), str(error)
            finally:
                viewer_api.MAXIMUM_WHOLE_FILE_BYTES = original_whole_file_budget
            assert viewer_api.WHOLE_FILE_BUDGET_LABEL == "64 MiB"

            # Catalog is cached until the store changes.
            original_builder = viewer_api._build_catalog

            def fail_builder():
                raise AssertionError("the catalog cache missed")

            viewer_api._build_catalog = fail_builder
            try:
                viewer_api.catalog()
            finally:
                viewer_api._build_catalog = original_builder
            (capture_folder / "ride_1.metrics.jsonl").write_text('{"kind":"frame","n":1}\n', encoding="utf-8")
            assert viewer_api.catalog()["benchmarks"], "a changed capture did not invalidate the catalog"

            # Job history is bounded and finished jobs stay queryable.
            viewer_jobs.MAXIMUM_JOB_HISTORY = 2
            viewer_server.ViewerRequestHandler.jobs = viewer_jobs.JobRegistry()
            jobs = []
            for index in range(3):
                job = viewer_jobs.Job(
                    "self_test_history",
                    [],
                    command=[sys.executable, "-u", "-c", f"print('job {index}')"],
                )
                viewer_server.ViewerRequestHandler.jobs.track(job)
                jobs.append(job)
                deadline = time.time() + 5
                while time.time() < deadline and job.state == "running":
                    time.sleep(0.02)
                assert job.state == "passed", job.snapshot(0)

            server = viewer_server.ViewerHTTPServer(("127.0.0.1", 0), viewer_server.ViewerRequestHandler)
            port = server.server_address[1]
            server_thread = threading.Thread(target=server.serve_forever, daemon=True)
            server_thread.start()
            try:
                connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                try:
                    connection.request("GET", f"/api/jobs/{jobs[-1].identifier}?offset=0")
                    response = connection.getresponse()
                    detail = json.loads(response.read())
                    assert response.status == 200 and "job 2" in detail["output"], detail
                    connection.request("GET", "/api/captures?benchmark=flythrough")
                    response = connection.getresponse()
                    captured = json.loads(response.read())
                    assert response.status == 200 and captured["captures"], captured
                    connection.request("GET", f"/api/capture?file={quote(str(whole_capture), safe='')}")
                    response = connection.getresponse()
                    body = response.read()
                    assert response.status == 200 and body == whole_text.encode("utf-8"), (response.status, body[:80])
                    assert response.getheader("X-Capture-Size") == str(whole_capture.stat().st_size)
                    connection.request("GET", "/api/captures?benchmark=flythrough")
                    response = connection.getresponse()
                    opened_after = json.loads(response.read())
                    assert any(entry.get("source") == "opened" for entry in opened_after["files"]), opened_after
                    connection.request("GET", f"/api/capture?file={quote(str(root / 'missing_capture.jsonl'), safe='')}")
                    response = connection.getresponse()
                    missing_payload = json.loads(response.read())
                    assert response.status == 404 and "error" in missing_payload, (response.status, missing_payload)
                    viewer_api.MAXIMUM_WHOLE_FILE_BYTES = 4
                    try:
                        connection.request("GET", f"/api/capture?file={quote(str(whole_capture), safe='')}")
                        response = connection.getresponse()
                        too_large = json.loads(response.read())
                        assert response.status == 413 and "4 bytes" in too_large["error"], (response.status, too_large)
                    finally:
                        viewer_api.MAXIMUM_WHOLE_FILE_BYTES = original_whole_file_budget
                    connection.request("GET", "/api/catalog")
                    response = connection.getresponse()
                    catalog_payload = json.loads(response.read())
                    assert response.status == 200 and "recent_jobs" in catalog_payload, catalog_payload
                    recent_jobs = catalog_payload["recent_jobs"]
                    assert len(recent_jobs) == 2 and jobs[0].identifier not in {entry["id"] for entry in recent_jobs}
                    connection.request("GET", "/api/options?benchmark=flythrough")
                    response = connection.getresponse()
                    response.read()
                    assert response.status == 404, response.status
                finally:
                    connection.close()
            finally:
                server.shutdown()
                server.server_close()
                server_thread.join(timeout=2)
        finally:
            viewer_jobs.MAXIMUM_JOB_HISTORY = original_cap
            viewer_api.BENCHMARK_PROJECTS_ROOT = original_projects_root
            viewer_api.MAXIMUM_WHOLE_FILE_BYTES = original_whole_file_budget
            viewer_api.clear_opened_capture_files()
            viewer_server.ViewerRequestHandler.jobs = previous_jobs
            locations.use_measurements_root(None)
            viewer_api._CATALOG_CACHE.clear()
            viewer_api._TREND_CACHE.clear()
            viewer_api._CAPTURE_CACHE.clear()


def check_capture_import() -> None:
    """Importing captures: metrics, gauges, channels, scopes, attachments and history."""
    import json
    import tempfile
    from pathlib import Path

    from . import capture_import, comparison, locations, measurement, storage, viewer_api

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        locations.use_measurements_root(str(root))
        viewer_api._CATALOG_CACHE.clear()
        viewer_api._CAPTURE_CACHE.clear()
        try:
            capture = root / "synthetic_trace.jsonl"
            lines = [
                json.dumps({"kind": "header", "format": "pill-capture", "version": 3, "source": "trace", "trace": "synthetic_trace"}),
                json.dumps({"kind": "channel", "name": "frame_time", "state": "gathered"}),
                json.dumps({"kind": "channel", "name": "scopes", "state": "gathered"}),
                json.dumps({"kind": "metric", "id": 1, "name": "engine.frame_time_ms", "type": "histogram", "unit": "ms", "description": "Frame time", "channel": "frame_time"}),
                json.dumps({"kind": "metric", "id": 2, "name": "ecs.entities", "type": "gauge", "unit": "count", "description": "Entities", "channel": "entity_count"}),
                json.dumps({"kind": "call_site", "id": 2, "name": "frame", "function": "run", "file": "src/lib.rs", "line": 20, "lane": "coarse"}),
                json.dumps({"kind": "call_site", "id": 3, "name": "physics", "function": "step", "file": "src/physics.rs", "line": 42, "lane": "coarse"}),
                json.dumps({"kind": "scope_node", "node": 1, "parent": 0, "call_site": 2}),
                json.dumps({"kind": "scope_node", "node": 2, "parent": 1, "call_site": 3}),
                json.dumps({"kind": "thread", "id": 0, "name": "main", "root": "frame"}),
                json.dumps({"kind": "scope_batch", "n": 9, "th": 0, "t0": 0, "s": [1, 2], "node": [1, 2], "p": [0, 1], "b": [0, 100], "e": [400, 300]}),
            ]
            for frame in range(10):
                values = [[1, 1.0 + frame]]
                if frame in (0, 5):
                    values.append([2, 5 if frame == 0 else 8])
                scopes = [[1, 1.2, 0.8, 1], [2, 0.4, 0.4, 1]] if frame == 9 else []
                lines.append(json.dumps({"kind": "frame", "n": frame, "t_ns": frame * 1000000, "values": values, "scope_totals": scopes}))
            graph_surface = {
                "surface_id": 0,
                "budget_bytes_per_pixel": 4,
                "bytes_per_pixel": 1.5,
                "within_budget": True,
                "captured": True,
                "frame_context": {"frame_sequence": 5, "surface_id": 0},
                "nodes": [
                    {"name": "frame", "state": "ran", "execution_order": 0, "reason": None},
                    {"name": "overlay", "state": "dropped", "execution_order": None, "reason": "not needed"},
                ],
                "resources": [],
                "edges": [],
                "once_per_frame": [],
                "passes": [],
            }
            graph_document = {
                "schema_version": 1,
                "timings": {"frame_sequence": None},
                "surfaces": [graph_surface],
            }
            lines.append(json.dumps({"kind": "render_graph", "n": 5, "surface": 0, "graph": graph_document}))
            lines.append(json.dumps({"kind": "end", "frames": 10}))
            capture.write_text("\n".join(lines) + "\n", encoding="utf-8")

            first = capture_import.import_capture(capture, label="first", notes=["synthetic import"])
            document = first["document"]
            assert measurement.validate_document(document) == [], document
            assert document["benchmark"] == "synthetic_trace", document["benchmark"]
            assert document["label"] == "first" and "synthetic import" in document["notes"]
            metrics = {metric["id"]: metric for metric in document["metrics"]}
            frame_time = metrics["engine.frame_time_ms"]
            assert frame_time["unit"] == "ms" and frame_time["better"] == "lower", frame_time
            for key in ("mean", "median", "percentile_95", "percentile_99", "maximum"):
                assert key in frame_time["summary"], (key, frame_time["summary"])
            assert len(frame_time["samples"]) == 10 and frame_time["samples"][-1] == 10.0, frame_time["samples"]
            entities = metrics["ecs.entities"]
            assert entities["unit"] == "count" and entities["better"] is None, entities
            assert entities["samples"] == [5.0] * 5 + [8.0] * 5, entities["samples"]
            breakdown_ids = {breakdown["id"] for breakdown in document["breakdowns"]}
            assert "channel_frame_time" in breakdown_ids, breakdown_ids
            assert any("physics" in identifier and identifier.endswith(".inclusive") for identifier in metrics), metrics
            assert any("physics" in identifier and identifier.endswith(".calls") for identifier in metrics), metrics
            attachment_path = root / "synthetic_trace" / first["run_id"] / capture.name
            assert attachment_path.is_file(), attachment_path
            assert attachment_path.read_text(encoding="utf-8") == capture.read_text(encoding="utf-8")
            assert document["attachments"]["capture"]["files"] == [capture.name], document["attachments"]

            second = capture_import.import_capture(capture, label="second")
            assert second["run_id"] != first["run_id"], (first["run_id"], second["run_id"])
            compared = comparison.compare_documents(second["document"], first["document"])
            assert compared["metrics"] and all(row["verdict"] != "regressed" for row in compared["metrics"]), compared

            runs, problems = storage.list_runs("synthetic_trace")
            assert not problems and len(runs.get("synthetic_trace", [])) == 2, (runs, problems)
            viewer_api._CATALOG_CACHE.clear()
            catalog = viewer_api.catalog()
            imported_benchmark = next(
                item for item in catalog["benchmarks"] if item["name"] == "synthetic_trace"
            )
            assert len(imported_benchmark["runs"]) == 2, imported_benchmark
            viewer_api._CAPTURE_CACHE.clear()
            listed = viewer_api.capture_files("synthetic_trace")
            source_paths = [entry["path"] for entry in listed["files"] if entry["source"] == "run"]
            assert any(path.endswith(capture.name) for path in source_paths), source_paths

            sample = Path(__file__).resolve().parent.parent / "sample_capture.jsonl"
            imported_sample = capture_import.import_capture(sample, label="sample")
            sample_doc = imported_sample["document"]
            assert measurement.validate_document(sample_doc) == [], sample_doc
            sample_ids = {metric["id"] for metric in sample_doc["metrics"]}
            assert "engine.frame_time_ms" in sample_ids and "ecs.entities" in sample_ids, sample_ids
            assert any("gpu_pass_ms" in identifier for identifier in sample_ids), sample_ids
            assert any("physics" in identifier and identifier.endswith(".self") for identifier in sample_ids), sample_ids
            sample_summary = next(
                metric["summary"] for metric in sample_doc["metrics"] if metric["id"] == "engine.frame_time_ms"
            )
            for key in ("mean", "median", "percentile_95", "percentile_99", "maximum"):
                assert key in sample_summary, (key, sample_summary)

            broken = root / "not_a_capture.txt"
            broken.write_text("this is not a capture\n", encoding="utf-8")
            try:
                capture_import.import_capture(broken)
                raise AssertionError("a non-capture file was imported")
            except capture_import.CaptureImportError as error:
                assert "pill-capture" in str(error), str(error)
        finally:
            locations.use_measurements_root(None)
            viewer_api._CATALOG_CACHE.clear()
            viewer_api._CAPTURE_CACHE.clear()


def check_live_page_model() -> None:
    """The live page's JS capture model: whole files, gauges, channels and frames."""
    import shutil
    import subprocess
    from pathlib import Path

    node = shutil.which("node")
    assert node, "Node.js is required for the live page model checks"
    script = Path(__file__).with_name("live_page_checks.mjs")
    result = subprocess.run(
        [node, str(script)],
        capture_output=True,
        text=True,
        timeout=120,
        encoding="utf-8",
        errors="replace",
    )
    assert result.returncode == 0, result.stderr or result.stdout


def _load_browser_devtools():
    """The shared DevTools client under `devops/core`."""
    import importlib.util
    from pathlib import Path

    path = Path(__file__).resolve().parents[3] / "core" / "browser_devtools.py"
    spec = importlib.util.spec_from_file_location("pillmark_browser_devtools", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _wait_for_page(devtools, expression: str, description: str, timeout: float = 60.0) -> None:
    """Waits until a page expression is truthy and names what timed out."""
    import time

    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if devtools.evaluate(expression):
            return
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {description}")


def _percentile(values: List[float], fraction: float) -> float:
    """The nearest-rank percentile of a non-empty sample."""
    import math

    ordered = sorted(values)
    index = max(0, math.ceil(fraction * len(ordered)) - 1)
    return ordered[index]


def _drive_timeline_interactions(devtools, seconds: float = 2.0) -> dict:
    """Runs wheel zoom, right-drag pan and hover while timing drawn frames."""
    import time

    devtools.evaluate("window.pillPerf.start()")
    deadline = time.monotonic() + seconds
    index = 0
    while time.monotonic() < deadline:
        x = 340 + (index % 8) * 80
        y = 235 + (index % 5) * 30
        devtools.command(
            "Input.dispatchMouseEvent",
            {"type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0},
        )
        if index % 30 == 0:
            devtools.command(
                "Input.dispatchMouseEvent",
                {"type": "mouseWheel", "x": 700, "y": 300, "deltaX": 0, "deltaY": -120},
            )
        if index % 45 == 15:
            devtools.command(
                "Input.dispatchMouseEvent",
                {
                    "type": "mousePressed",
                    "x": 700,
                    "y": 300,
                    "button": "right",
                    "buttons": 2,
                    "clickCount": 1,
                },
            )
            devtools.command(
                "Input.dispatchMouseEvent",
                {
                    "type": "mouseMoved",
                    "x": 760,
                    "y": 310,
                    "button": "right",
                    "buttons": 2,
                },
            )
            devtools.command(
                "Input.dispatchMouseEvent",
                {
                    "type": "mouseReleased",
                    "x": 760,
                    "y": 310,
                    "button": "right",
                    "buttons": 0,
                },
            )
        index += 1
        time.sleep(0.015)
    times = devtools.evaluate("window.pillPerf.stop()") or []
    assert len(times) >= 10, f"the page drew only {len(times)} timed frames"
    return {
        "count": len(times),
        "p50": _percentile(times, 0.50),
        "p95": _percentile(times, 0.95),
        "maximum": max(times),
    }


def check_live_timeline_performance() -> None:
    """The timeline draws a measured capture and a growing stream under 16.7 ms p95."""
    import shutil
    import threading
    import time
    from pathlib import Path
    from urllib.parse import quote

    from . import capture_generator, viewer_jobs, viewer_server

    devtools_module = _load_browser_devtools()
    browser = devtools_module.find_browser()
    if not browser:
        print(
            "  [SKIP] live timeline performance: no Chrome or Edge found; "
            f"set PILL_WEB_BROWSER or install one of {devtools_module.BROWSER_CANDIDATES}"
        )
        return

    repository_root = Path(__file__).resolve().parents[4]
    perf_directory = repository_root / "local" / "pill-mark" / "perf"
    shutil.rmtree(perf_directory, ignore_errors=True)
    perf_directory.mkdir(parents=True, exist_ok=True)
    standard_path = perf_directory / "standard.jsonl"
    whole_path = perf_directory / "whole-file.jsonl"
    live_path = perf_directory / "live.jsonl"

    previous_jobs = viewer_server.ViewerRequestHandler.jobs
    viewer_server.ViewerRequestHandler.jobs = viewer_jobs.JobRegistry()
    server = viewer_server.ViewerHTTPServer(("127.0.0.1", 0), viewer_server.ViewerRequestHandler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    live_thread = None
    live_info: dict = {}
    try:
        standard_info = capture_generator.write_capture(standard_path, "standard")
        assert standard_info["frames"] == capture_generator.STANDARD_FRAMES, standard_info
        assert standard_info["scopes"] == (
            standard_info["frames"] * capture_generator.TOTAL_SCOPES_PER_FRAME
        ), standard_info
        assert standard_info["bytes"] <= capture_generator.WHOLE_FILE_BYTES, standard_info
        whole_info = capture_generator.write_capture(whole_path, "whole-file")
        assert whole_info["bytes"] <= capture_generator.WHOLE_FILE_BYTES, whole_info
        assert whole_info["bytes"] > capture_generator.WHOLE_FILE_BYTES - 64 * 1024, whole_info

        with devtools_module.BrowserSession(browser) as session:
            devtools = session.devtools

            def load_whole_capture(path: Path, info: dict, label: str) -> dict:
                url = (
                    f"http://127.0.0.1:{port}/live?perf=1&file="
                    f"{quote(str(path), safe='')}"
                )
                devtools.command("Page.navigate", {"url": url})
                _wait_for_page(
                    devtools,
                    "window.pillCaptureModel && window.pillTimelineView && "
                    f"window.pillCaptureModel.frames.length >= {info['frames']} && "
                    "window.pillTimelineView.glRenderer !== null && "
                    "window.pillTimelineView.geometry !== null && "
                    "!window.pillTimelineView.dirty && "
                    "window.pillTimelineView.instanceCount > 0",
                    f"{label} capture to load",
                    timeout=90.0,
                )
                devtools.errors.clear()
                result = _drive_timeline_interactions(devtools)
                assert result["p95"] <= 16.7, f"{label} p95 {result['p95']:.2f} ms: {result}"
                print(
                    f"    {label} whole file: {info['bytes']:,} bytes, {info['frames']:,} frames, "
                    f"{result['count']} timed draws, p50 {result['p50']:.2f} ms, "
                    f"p95 {result['p95']:.2f} ms, max {result['maximum']:.2f} ms"
                )
                return result

            load_whole_capture(standard_path, standard_info, "standard 60 s")
            load_whole_capture(whole_path, whole_info, "64 MiB")

            live_info = {"started": 0}

            def publish_live_capture() -> None:
                live_info.update(
                    capture_generator.write_capture(
                        live_path, "standard", pace_seconds=0.002
                    )
                )

            live_thread = threading.Thread(target=publish_live_capture, daemon=True)
            live_thread.start()
            deadline = time.monotonic() + 10
            while (not live_path.is_file() or live_path.stat().st_size < 1024) and time.monotonic() < deadline:
                time.sleep(0.02)
            assert live_path.is_file(), "the generator did not create the live capture"

            devtools.command(
                "Page.navigate", {"url": f"http://127.0.0.1:{port}/live?perf=1"}
            )
            _wait_for_page(
                devtools,
                "window.pillCaptureModel && window.pillTimelineView && window.pillPerf",
                "the live page",
            )
            devtools.errors.clear()
            devtools.evaluate(
                "(() => {"
                "  const source = document.getElementById('source');"
                "  source.value = 'file';"
                "  source.dispatchEvent(new Event('change'));"
                "  const value = document.getElementById('source-value');"
                f"  value.value = {str(live_path)!r};"
                "  value.dispatchEvent(new Event('input'));"
                "  document.getElementById('connect').click();"
                "})()"
            )
            _wait_for_page(
                devtools,
                "window.pillCaptureModel.frames.length >= 20 && "
                "window.pillTimelineView.geometry !== null && "
                "window.pillTimelineView.instanceCount > 0",
                "live capture frames to arrive",
                timeout=20.0,
            )
            frames_before = devtools.evaluate("window.pillCaptureModel.frames.length")
            live_result = _drive_timeline_interactions(devtools, seconds=2.5)
            frames_after = devtools.evaluate("window.pillCaptureModel.frames.length")
            assert frames_after > frames_before, (
                f"the live page did not grow while timing: {frames_before} -> {frames_after}"
            )
            assert live_result["p95"] <= 16.7, (
                f"live feed p95 {live_result['p95']:.2f} ms: {live_result}"
            )
            live_thread.join(timeout=60)
            assert not live_thread.is_alive(), "the live capture generator did not finish"
            assert live_info.get("frames") == capture_generator.STANDARD_FRAMES, live_info
            print(
                f"    live feed: {frames_before:,} -> {frames_after:,} frames while timing, "
                f"{live_result['count']} timed draws, p50 {live_result['p50']:.2f} ms, "
                f"p95 {live_result['p95']:.2f} ms, max {live_result['maximum']:.2f} ms"
            )
            assert not devtools.errors, devtools.errors[:5]
    finally:
        if live_thread is not None and live_thread.is_alive():
            live_thread.join(timeout=30)
        server.shutdown()
        server.server_close()
        viewer_server.ViewerRequestHandler.jobs = previous_jobs
        shutil.rmtree(perf_directory, ignore_errors=True)


CHECKS: List[Tuple[str, Callable[[], None]]] = [
    ("exact rank test", check_exact_rank_test),
    ("tied rank test", check_tied_rank_test),
    ("summary", check_summary),
    ("comparison verdicts", check_verdicts),
    ("scope tree breakdowns", check_scope_tree_breakdowns),
    ("report tree rows", check_report_tree_rows),
    ("log parsers", check_parsers),
    ("module timings", check_module_timings),
    ("capture startup metrics", check_capture_startup_metrics),
    ("log tokens", check_log_tokens),
    ("measurement schema", check_measurement_schema),
    ("capture export reader", check_metrics_export_reader),
    ("sample capture", check_sample_capture),
    ("cargo timings report", check_cargo_timings),
    ("cold build directories", check_cold_build_directories),
    ("measurements directory option", check_measurements_directory_option),
    ("window capture metrics", check_window_capture),
    ("shot controls", check_shot_controls),
    ("viewer static files", check_viewer_static_files),
    ("viewer server", check_viewer_server),
    ("capture ingest", check_capture_ingest),
    ("viewer API", check_viewer_api),
    ("capture import", check_capture_import),
    ("live page model", check_live_page_model),
    ("live timeline performance", check_live_timeline_performance),
]


def run(only: str = "") -> int:
    """Runs every check, or the ones whose name contains `only`; returns 0 when all pass."""
    selected = [(name, check) for name, check in CHECKS if not only or only in name]
    if not selected:
        print(f"  no check name contains {only!r}")
        return 1
    failures = 0
    for name, check in selected:
        try:
            check()
            print(f"  [OK]   {name}")
        except AssertionError as error:
            failures += 1
            print(f"  [FAIL] {name}: {error}")
    print(f"\n  {len(selected) - failures}/{len(selected)} checks passed")
    return 1 if failures else 0
