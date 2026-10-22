#!/usr/bin/env python3
"""资源采样工具的确定性单测；不探查患者或其他进程。"""
import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("resource_sample", Path(__file__).with_name("resource_sample.py"))
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class ResourceSampleTests(unittest.TestCase):
    def test_cpu_duration_formats(self):
        for text, seconds in [("00:00.12", 0.12), ("12:34.56", 754.56), ("01:02:03", 3723), ("2-01:02:03.25", 176523.25)]:
            self.assertAlmostEqual(MODULE.cpu_seconds(text), seconds)
        for text in ["", "NaN", "1:NaN", "-1:00", "1:60", "1:60:00", "1-12:34", "0-12:34", "1-24:00:00"]:
            with self.assertRaises(MODULE.SampleError):
                MODULE.cpu_seconds(text)

    def test_row_units_and_whitelist(self):
        identity, cpu, rss = MODULE.parse_row("7 00:00.12 1024 Tue Oct 13 08:00:00 2026", 7)
        self.assertEqual(rss, 1024 * 1024)
        self.assertEqual(cpu, 0.12)
        self.assertEqual(identity, "Tue Oct 13 08:00:00 2026")
        for text in ["", "7 private-error-text", "8 00:00 0 Tue Oct 13 08:00:00 2026", "7 00:00 -1 Tue Oct 13 08:00:00 2026"]:
            with self.assertRaises(MODULE.SampleError):
                MODULE.parse_row(text, 7)

    def test_query_only_requests_explicit_pid_and_numeric_fields(self):
        result = type("Result", (), {"returncode": 0, "stdout": "7 00:00 1 Tue Oct 13 08:00:00 2026"})()
        with patch.object(MODULE.subprocess, "run", return_value=result) as run:
            MODULE.query_process(7)
        self.assertEqual(run.call_args.args[0], ["/bin/ps", "-p", "7", "-o", "pid=", "-o", "time=", "-o", "rss=", "-o", "lstart="])
        self.assertEqual(run.call_args.kwargs["env"], {"LC_ALL": "C"})
        self.assertNotIn("shell", run.call_args.kwargs)

    def test_query_failure_is_static(self):
        with patch.object(MODULE.subprocess, "run", side_effect=OSError("private-error-text")):
            with self.assertRaisesRegex(MODULE.SampleError, "^query_failed$"):
                MODULE.query_process(7)

    def test_incomplete_cli_returns_nonzero_and_saves_reason(self):
        import json
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "incomplete.json"
            with patch.object(MODULE.platform, "system", return_value="Darwin"), patch.object(MODULE, "collect", return_value={"status": "process_missing"}), contextlib.redirect_stdout(io.StringIO()) as stdout:
                self.assertEqual(MODULE.main(["--pid", "7", "--output", str(output)]), 2)
            self.assertEqual(json.loads(output.read_text())["status"], "process_missing")
            self.assertEqual(stdout.getvalue(), "RESOURCE_SAMPLE_INCOMPLETE\n")

    def test_cpu_interval_first_null_and_can_exceed_one_core(self):
        sampler = MODULE.Sampler()
        first = sampler.accept(7, ("start", 10., 1024), 0.1, 0.3, 0.)
        second = sampler.accept(7, ("start", 15., 2048), 2.1, 2.3, 0.)
        self.assertIsNone(first["cpu_interval_pct"])
        self.assertAlmostEqual(second["cpu_interval_pct"], 250.)
        self.assertEqual(first["elapsed_us"], 200000)
        self.assertEqual(first["query_us"], 200000)
        self.assertNotIn("start", second)

    def test_reused_pid_stops(self):
        sampler = MODULE.Sampler()
        sampler.accept(7, ("first", 10., 1), 0, 0.1, 0)
        with self.assertRaisesRegex(MODULE.SampleError, "process_identity_changed"):
            sampler.accept(7, ("second", 11., 1), 1, 1.1, 0)

    def test_regressed_counter_and_clock_stop(self):
        sampler = MODULE.Sampler()
        sampler.accept(7, ("first", 10., 1), 0, 0.1, 0)
        with self.assertRaisesRegex(MODULE.SampleError, "cpu_counter_regressed"):
            sampler.accept(7, ("first", 9., 1), 1, 1.1, 0)
        with self.assertRaisesRegex(MODULE.SampleError, "invalid_clock"):
            sampler.accept(7, ("first", 11., 1), 2, 1, 0)

    def test_bounded_window_and_observed_peak(self):
        now = [0.]
        def pause(seconds):
            now[0] += seconds
        def query(pid):
            now[0] += 0.01
            return "start", now[0], 1024
        report = MODULE.collect([7], 0.25, 0.1, query, lambda: now[0], pause)
        self.assertEqual(report["status"], "complete")
        self.assertEqual(report["samples_per_pid"], {"7": 3})
        self.assertEqual(report["rss_total_observed_peak_bytes"], 1024)
        self.assertAlmostEqual(report["observed_duration_s"], 0.25)
        self.assertIsNone(report["gpu_residency_bytes"])

    def test_incomplete_process_set_preserves_partial_sample(self):
        def query(pid):
            if pid == 2:
                raise MODULE.SampleError("process_missing")
            return "start", 1., 1024
        report = MODULE.collect([1, 2], 1, 0.1, query, lambda: 0., lambda _: None)
        self.assertEqual(report["status"], "process_missing")
        self.assertEqual(report["samples_per_pid"], {"1": 1, "2": 0})
        self.assertFalse(report["cycles"][0]["complete"])
        self.assertIsNone(report["rss_total_observed_peak_bytes"])
        self.assertIsNone(report["cycles"][0]["rss_total_bytes"])

    def test_output_never_overwrites_or_queries_on_collision(self):
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "existing.json"
            output.write_text("original")
            with patch.object(MODULE, "collect") as collect, contextlib.redirect_stdout(io.StringIO()) as stdout:
                self.assertEqual(MODULE.main(["--pid", "7", "--output", str(output)]), 2)
            self.assertEqual(output.read_text(), "original")
            collect.assert_not_called()
            self.assertNotIn(str(output), stdout.getvalue())

    def test_invalid_arguments_are_static_and_no_output(self):
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "absent.json"
            for extra in [["--duration", "NaN"], ["--interval", "0"], ["--pid", "7"], ["--mode", "B"], ["--duration", "private-error-text"]]:
                with contextlib.redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit) as error:
                    MODULE.main(["--pid", "7", "--output", str(output), *extra])
                self.assertEqual(error.exception.code, 2)
                self.assertEqual(stderr.getvalue(), "RESOURCE_ARGUMENT_INVALID\n")
                self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
