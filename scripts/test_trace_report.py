#!/usr/bin/env python3
"""trace 完整性/关联/分位数的脱敏合成回归；不读患者或启动进程。"""
import contextlib
import copy
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("trace_report", Path(__file__).with_name("trace_report.py"))
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)
HEADER = {"schema": 1, "clock": "monotonic_us", "present": None}


def event(stage, elapsed, request=1, lane=1, outcome=None, value=None):
    return {"request": request, "lane": lane, "generation": 0, "revision": request, "elapsed_us": elapsed, "stage": stage, "outcome": outcome, "value": value}


def records(events, overflow=0):
    return [copy.deepcopy(HEADER), *events, {"footer": True, "events": len(events), "overflow": overflow}]


def worker(request=1, delay=2000, outcome="committed", lane=1):
    events = [event("request", 100, request, lane), event("enqueue", 200, request, lane), event("start", 300, request, lane), event("compute_done", delay, request, lane), event("worker_done", delay + 10, request, lane)]
    if outcome == "committed":
        events.append(event("commit", delay + 100, request, lane))
    events.append(event("terminal", delay + 110, request, lane, outcome=outcome))
    return events


class TraceReportTests(unittest.TestCase):
    def test_nearest_rank_and_empty(self):
        self.assertEqual(MODULE.statistics([]), {"n": 0, "p50": None, "p95": None})
        self.assertEqual(MODULE.statistics([9]), {"n": 1, "p50": 9, "p95": 9})
        self.assertEqual(MODULE.statistics(list(range(1, 21))), {"n": 20, "p50": 10, "p95": 19})
        self.assertEqual(MODULE.statistics([3, 1, 2]), {"n": 3, "p50": 2, "p95": 3})

    def test_interleaved_and_reverse_order_are_correlated_by_request(self):
        events = worker(1, delay=2000) + worker(2, delay=4000, lane=2)
        report = MODULE.analyze(records(list(reversed(events))))
        self.assertEqual(report["request_count"], 2)
        self.assertEqual(report["timings"]["request_to_commit_ms"], {"n": 2, "p50": 2.0, "p95": 4.0})
        self.assertEqual(report["lanes"]["2"]["request_to_commit_ms"]["n"], 1)
        self.assertIsNone(report["samples"][0]["timings"]["request_to_paint_ms"])
        self.assertEqual(report["timings"]["request_to_paint_ms"]["n"], 0)

    def test_real_end_to_end_quantile_is_not_sum_of_phase_quantiles(self):
        events = worker(1, 900) + worker(2, 900)
        for e in events:
            if e["request"] == 1 and e["stage"] == "enqueue":
                e["elapsed_us"] = 800
            if e["request"] == 1 and e["stage"] == "start":
                e["elapsed_us"] = 850
        report = MODULE.analyze(records(events))
        self.assertEqual(report["timings"]["request_to_commit_ms"]["p95"], 0.9)
        self.assertEqual(report["timings"]["start_to_compute_done_ms"]["p95"], 0.6)

    def test_cache_hit_and_direct_commit_do_not_forge_worker_times(self):
        events = [event("request", 1), event("image_hit", 2), event("commit", 3), event("terminal", 4, outcome="committed"), event("paint", 5), event("frame_callback", 6)]
        events += [event("request", 1, 2, 4), event("commit", 3, 2, 4), event("terminal", 4, 2, 4, outcome="committed")]
        report = MODULE.analyze(records(events))
        self.assertEqual([s["path"] for s in report["samples"]], ["image_hit", "direct"])
        self.assertIsNone(report["samples"][0]["timings"]["enqueue_to_start_ms"])
        self.assertEqual(report["timings"]["request_to_paint_ms"]["n"], 1)
        self.assertEqual(report["paths"]["direct"]["request_to_commit_ms"]["n"], 1)

    def test_failures_and_cancelled_do_not_enter_success_statistics(self):
        events = worker()
        for request, outcome in enumerate(MODULE.OUTCOMES[1:], 2):
            events += [event("request", 1, request), event("terminal", 2, request, outcome=outcome)]
        report = MODULE.analyze(records(events))
        self.assertEqual(report["request_count"], 9)
        self.assertEqual(report["success_count"], 1)
        self.assertTrue(all(value == 1 for value in report["outcomes"].values()))

    def test_superseded_can_have_late_worker_and_stale_events(self):
        events = worker(outcome="superseded")
        events[-1]["elapsed_us"] = 250
        events.append(event("stale_result", 3000))
        report = MODULE.analyze(records(events))
        self.assertEqual(report["success_count"], 0)
        self.assertEqual(report["outcomes"]["superseded"], 1)
        self.assertEqual(report["diagnostic_events"]["stale_result"], 1)

    def test_pending_drop_without_start_is_complete(self):
        events = [event("request", 1), event("enqueue", 2), event("terminal", 3, outcome="superseded"), event("pending_dropped", 4)]
        self.assertEqual(MODULE.analyze(records(events))["outcomes"]["superseded"], 1)

    def test_failed_diagnostics_exclude_an_already_committed_request(self):
        for stage in ("worker_panic", "stale_result", "result_dropped", "pending_dropped"):
            report = MODULE.analyze(records(worker() + [event(stage, 5000)]))
            self.assertEqual(report["outcomes"]["committed"], 1)
            self.assertEqual(report["success_count"], 0)
            self.assertEqual(report["committed_excluded_by_diagnostic"][stage], 1)

    def test_dvh_first_curve_is_ui_time_and_need_not_precede_compute_done(self):
        events = worker(lane=5)
        events.append(event("first_curve", 2050, lane=5))
        report = MODULE.analyze(records(events))
        self.assertEqual(report["timings"]["request_to_first_curve_ms"]["p50"], 1.95)
        self.assertEqual(report["success_count"], 1)
        events[-2]["outcome"] = "failed"
        events[:] = [e for e in events if e["stage"] != "commit"]
        self.assertEqual(MODULE.analyze(records(events))["timings"]["request_to_first_curve_ms"]["n"], 0)

    def test_worker_done_and_commit_have_no_fixed_relative_order(self):
        for timestamp in (2010, 2200):
            events = worker()
            next(e for e in events if e["stage"] == "worker_done")["elapsed_us"] = timestamp
            self.assertEqual(MODULE.analyze(records(events))["success_count"], 1)

    def test_observed_snapshots_not_rss_and_unknown_not_zero(self):
        events = worker() + [event("image_bytes", 500, value=17), event("image_bytes", 700, value=34), event("pending", 700, value=None)]
        report = MODULE.analyze(records(events))
        self.assertEqual(report["observed_numeric_snapshots"]["image_bytes"], {"n": 2, "max": 34})
        self.assertEqual(report["observed_numeric_snapshots"]["pending"], {"n": 0, "max": None})
        self.assertIsNone(report["present"])
        self.assertNotIn("rss", report)

    def test_many_lanes_are_grouped_without_losing_failed_only_lanes(self):
        events = []
        for request in range(1, 101):
            events += worker(request, lane=request, outcome="failed" if request == 100 else "committed")
        report = MODULE.analyze(records(events))
        self.assertEqual(len(report["lanes"]), 100)
        self.assertEqual(report["lanes"]["99"]["request_to_commit_ms"]["n"], 1)
        self.assertEqual(report["lanes"]["100"]["request_to_commit_ms"]["n"], 0)

    def test_invalid_arguments_are_static(self):
        with contextlib.redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit) as error:
            MODULE.main(["--private-text"])
        self.assertEqual(error.exception.code, 2)
        self.assertEqual(stderr.getvalue(), "TRACE_ARGUMENT_INVALID\n")

    def test_empty_complete_log_is_explicit_zero_samples(self):
        report = MODULE.analyze(records([]))
        self.assertEqual(report["request_count"], 0)
        self.assertEqual(report["success_count"], 0)
        self.assertIsNone(report["timings"]["request_to_commit_ms"]["p95"])

    def test_footer_count_overflow_and_boundary_are_required(self):
        for bad in [records(worker())[:-1], records(worker(), 1), records(worker()) + [event("paint", 3000)], records(worker()[1:]), records(worker()[:-1])]:
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze(bad)
        bad = records(worker())
        bad[-1]["events"] -= 1
        with self.assertRaisesRegex(MODULE.TraceError, "footer_count_mismatch"):
            MODULE.analyze(bad)

    def test_duplicate_phase_terminal_and_identity_conflict_rejected(self):
        for extra in [event("terminal", 4000, outcome="failed"), event("commit", 4000), event("request", 1)]:
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze(records(worker() + [extra]))
        bad = worker()
        bad[-1]["generation"] = 1
        with self.assertRaisesRegex(MODULE.TraceError, "identity_conflict"):
            MODULE.analyze(records(bad))

    def test_lifecycle_missing_worker_and_cache_contradictions_rejected(self):
        for removed in ("enqueue", "start", "compute_done", "worker_done", "commit"):
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze(records([e for e in worker() if e["stage"] != removed]))
        for added in [event("paint", 1), event("frame_callback", 5000), event("image_hit", 500), event("geometry_hit", 500)]:
            events = worker() + [added]
            if added["stage"] == "geometry_hit":
                events.append(event("geometry_miss", 600))
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze(records(events))

    def test_unsigned_and_field_whitelist(self):
        for key, value in [("request", 0), ("request", True), ("lane", -1), ("elapsed_us", 1.0), ("elapsed_us", 1 << 128), ("stage", "private-text"), ("value", 0), ("patient", "private-text"), ("outcome", "failed")]:
            bad = worker()
            bad[0][key] = value
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze(records(bad))

    def test_header_schema_and_types_are_strict(self):
        for key, value in [("schema", True), ("schema", 2), ("clock", "wall"), ("present", 0), ("extra", "private-text")]:
            bad = records(worker())
            bad[0][key] = value
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze(bad)

    def test_invalid_input_is_bounded_and_does_not_leak_content(self):
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / "input.jsonl"
            for text in ['{"a":1,"a":2}\n{}\n', "private-text\n{}\n", "{}\n"]:
                source.write_text(text)
                with self.assertRaises(MODULE.TraceError):
                    MODULE.load_records(source)
            source.write_text("123456")
            with patch.object(MODULE, "MAX_BYTES", 4), self.assertRaisesRegex(MODULE.TraceError, "input_limit"):
                MODULE.load_records(source)

    def test_cli_success_and_collision_do_not_overwrite_or_read_input(self):
        with tempfile.TemporaryDirectory() as folder:
            source, output = Path(folder) / "input.jsonl", Path(folder) / "report.json"
            source.write_text("".join(json.dumps(row) + "\n" for row in records(worker())))
            with contextlib.redirect_stdout(io.StringIO()) as stdout:
                self.assertEqual(MODULE.main(["--input", str(source), "--output", str(output)]), 0)
            self.assertEqual(stdout.getvalue(), "TRACE_REPORT_COMPLETE\n")
            original = output.read_bytes()
            with patch.object(MODULE, "load_records") as load, contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(MODULE.main(["--input", str(source), "--output", str(output)]), 2)
            load.assert_not_called()
            self.assertEqual(output.read_bytes(), original)

    def test_cli_incomplete_is_nonzero_and_contains_no_timings_or_input_text(self):
        with tempfile.TemporaryDirectory() as folder:
            source, output = Path(folder) / "input.jsonl", Path(folder) / "report.json"
            source.write_text("private-text\n{}\n")
            with contextlib.redirect_stdout(io.StringIO()) as stdout:
                self.assertEqual(MODULE.main(["--input", str(source), "--output", str(output)]), 2)
            report = json.loads(output.read_text())
            self.assertEqual(report["status"], "incomplete")
            self.assertNotIn("timings", report)
            self.assertNotIn("private-text", output.read_text() + stdout.getvalue())


def benchmark_records(n=3):
    header = {"schema": 1, "kind": "cpu_benchmark", "fixture": "synthetic-coordinate-gradient", "warmup": 100, "iterations": n, "clock": "monotonic_ns", "sample_scope": "compute_call_including_checksum", "scenarios": ["slice", "slice_isodose", "dvh"]}
    rows = [{"scenario": scenario, "sample": sample, "elapsed_ns": (sample + 1) * 1_000_000} for scenario in header["scenarios"] for sample in range(n)]
    return [header, *rows, {"footer": True, "samples": 3 * n}]


class BenchmarkReportTests(unittest.TestCase):
    def test_units_quantiles_and_original_sample_indices(self):
        data = benchmark_records()
        data[1:-1] = reversed(data[1:-1])
        report = MODULE.analyze_benchmark(data)
        self.assertEqual(report["scenarios"]["slice"], {"n": 3, "p50": 2.0, "p95": 3.0, "samples_ns": [1_000_000, 2_000_000, 3_000_000]})
        self.assertEqual(report["application_cache"], "not_applicable")

    def test_missing_footer_count_and_duplicate_sample_are_rejected(self):
        data = benchmark_records()
        variants = [data[:-1], data[:1] + data[2:], copy.deepcopy(data), copy.deepcopy(data)]
        variants[2][-1]["samples"] = 8
        variants[3][2]["sample"] = 0
        for bad in variants:
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze_benchmark(bad)

    def test_all_scenarios_must_have_all_samples(self):
        data = benchmark_records()
        data[-2]["scenario"] = "slice"
        data[-2]["sample"] = 1
        with self.assertRaises(MODULE.TraceError):
            MODULE.analyze_benchmark(data)

    def test_header_limits_and_numeric_types_are_strict(self):
        for key, value in [("iterations", 0), ("iterations", 100_001), ("iterations", True), ("warmup", 100.0), ("fixture", "private-text"), ("schema", True)]:
            bad = benchmark_records()
            bad[0][key] = value
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze_benchmark(bad)
        for key, value in [("sample", True), ("sample", -1), ("elapsed_ns", float("nan")), ("elapsed_ns", 1 << 128), ("scenario", "private-text"), ("patient", "private-text")]:
            bad = benchmark_records()
            bad[1][key] = value
            with self.assertRaises(MODULE.TraceError):
                MODULE.analyze_benchmark(bad)

    def test_benchmark_cli_and_incomplete_nonzero(self):
        with tempfile.TemporaryDirectory() as folder:
            source, output = Path(folder) / "samples.jsonl", Path(folder) / "report.json"
            source.write_text("".join(json.dumps(row) + "\n" for row in benchmark_records()))
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(MODULE.main(["--kind", "benchmark", "--input", str(source), "--output", str(output)]), 0)
            self.assertEqual(json.loads(output.read_text())["kind"], "cpu_benchmark_report")
            source.write_text("".join(json.dumps(row) + "\n" for row in benchmark_records()[:-1]))
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(MODULE.main(["--kind", "benchmark", "--input", str(source), "--output", str(Path(folder) / "incomplete.json")]), 2)
            self.assertNotIn("scenarios", json.loads((Path(folder) / "incomplete.json").read_text()))


if __name__ == "__main__":
    unittest.main()
