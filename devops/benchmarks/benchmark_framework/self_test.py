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
    # A comparison across two scope levels warns; one within a level does not.
    standard = {"benchmark": "x", "parameters": {"scope_profiling": "standard"}, "metrics": []}
    off = {"benchmark": "x", "parameters": {"scope_profiling": "off"}, "metrics": []}
    assert comparison.compare_documents(standard, off)["level_warning"]
    assert comparison.compare_documents(standard, dict(standard))["level_warning"] is None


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
        "│ ecs_performance_rust      project        -  7.3ms  1389.4ms  952.0ms  4.5MB       13",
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
    assert names == ["startup batch", "pill_rendering", "ecs_performance_rust"], names
    assert analytics["modules"][2]["load_ms"] == 1389.4


def check_module_spans() -> None:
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
    spans = module_spans(lines)
    assert [span.module for span in spans] == ["pill_rendering", "ecs_performance_rust"]
    first, second = spans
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
    assert "3 of 3 log tokens matched" in clean.summary(), clean.summary()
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
        # A scope node described in a warm-up window stays known to later
        # windows, which carry only its per-frame samples.
        with path.open("a", encoding="utf-8") as handle:
            handle.write(
                '{"t":0.25,"kind":"scope_node","node":1,"parent":0,"name":"frame",'
                '"function":"f","file":"x.rs","line":1,"lane":"standard","root":"frame"}\n'
            )
        warmup = reader.read_new()
        assert [node["node"] for node in warmup.scope_nodes()] == [1], warmup.scope_nodes()
        with path.open("a", encoding="utf-8") as handle:
            handle.write(
                '{"t":0.5,"kind":"scope","node":1,"inclusive_ms":[2.0,3.0],'
                '"self_ms":[1.0,1.5],"calls":[1,2]}\n'
            )
        window = reader.read_new()
        assert window.scope_nodes(), "the node table survives a later read"
        assert window.scope_samples(1) == [(2.0, 1.0, 1), (3.0, 1.5, 2)], window.scope_samples(1)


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
    from .cargo_timings import CompiledUnit, TimingsReport

    twice = TimingsReport(Path("twice.html"), "", "dev", 6.0, 2, "", [
        CompiledUnit(0, "syn", "3.0.5", "lib", 0.0, 2.0, ()),
        CompiledUnit(1, "syn", "3.0.5", "lib", 0.5, 3.0, ()),
    ])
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


CHECKS: List[Tuple[str, Callable[[], None]]] = [
    ("exact rank test", check_exact_rank_test),
    ("tied rank test", check_tied_rank_test),
    ("summary", check_summary),
    ("comparison verdicts", check_verdicts),
    ("scope tree breakdowns", check_scope_tree_breakdowns),
    ("log parsers", check_parsers),
    ("module spans", check_module_spans),
    ("log tokens", check_log_tokens),
    ("measurement schema", check_measurement_schema),
    ("metrics export reader", check_metrics_export_reader),
    ("cargo timings report", check_cargo_timings),
    ("cold build directories", check_cold_build_directories),
    ("measurements directory option", check_measurements_directory_option),
    ("window capture metrics", check_window_capture),
    ("shot controls", check_shot_controls),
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
