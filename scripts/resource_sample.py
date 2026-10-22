#!/usr/bin/env python3
"""macOS 可选进程采样：只读显式 PID 的 CPU 累计时间/RSS，不获取命令或数据路径。"""
import argparse
import json
import math
import platform
import subprocess
import time
from pathlib import Path


class SampleError(Exception):
    pass


class QuietParser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "RESOURCE_ARGUMENT_INVALID\n")


def cpu_seconds(text):
    try:
        days = 0
        has_days = "-" in text
        if has_days:
            day, text = text.split("-", 1)
            days = int(day)
            if days < 0:
                raise ValueError
        parts = text.split(":")
        if len(parts) not in (2, 3):
            raise ValueError
        seconds = float(parts[-1])
        minutes = int(parts[-2])
        hours = int(parts[0]) if len(parts) == 3 else 0
        if not math.isfinite(seconds) or not 0 <= seconds < 60 or minutes < 0 or hours < 0:
            raise ValueError
        if len(parts) == 3 and minutes >= 60:
            raise ValueError
        if has_days and (len(parts) != 3 or hours >= 24):
            raise ValueError
        return days * 86400 + hours * 3600 + minutes * 60 + seconds
    except (ValueError, OverflowError):
        raise SampleError("invalid_sample") from None


def parse_row(text, pid):
    parts = text.split()
    if not parts:
        raise SampleError("process_missing")
    try:
        if len(parts) != 8 or int(parts[0]) != pid:
            raise ValueError
        rss_kib = int(parts[2])
        if rss_kib < 0:
            raise ValueError
        return " ".join(parts[3:]), cpu_seconds(parts[1]), rss_kib * 1024
    except (ValueError, OverflowError):
        raise SampleError("invalid_sample") from None


def query_process(pid):
    try:
        result = subprocess.run(
            ["/bin/ps", "-p", str(pid), "-o", "pid=", "-o", "time=", "-o", "rss=", "-o", "lstart="],
            capture_output=True, text=True, timeout=3, env={"LC_ALL": "C"},
        )
    except (OSError, subprocess.SubprocessError):
        raise SampleError("query_failed") from None
    if result.returncode != 0:
        raise SampleError("process_missing" if result.returncode == 1 and not result.stdout.strip() else "query_failed")
    return parse_row(result.stdout, pid)


class Sampler:
    def __init__(self):
        self.identity = {}
        self.previous = {}

    def accept(self, pid, row, before, after, epoch):
        identity, cpu, rss = row
        if pid in self.identity and self.identity[pid] != identity:
            raise SampleError("process_identity_changed")
        if after < before:
            raise SampleError("invalid_clock")
        midpoint = (before + after) / 2
        cpu_pct = None
        if pid in self.previous:
            previous_time, previous_cpu = self.previous[pid]
            if cpu < previous_cpu:
                raise SampleError("cpu_counter_regressed")
            if midpoint <= previous_time:
                raise SampleError("invalid_clock")
            cpu_pct = (cpu - previous_cpu) / (midpoint - previous_time) * 100
        self.identity[pid] = identity
        self.previous[pid] = midpoint, cpu
        return {
            "pid": pid,
            "elapsed_us": round((midpoint - epoch) * 1_000_000),
            "query_us": round((after - before) * 1_000_000),
            "cpu_time_s": cpu,
            "cpu_interval_pct": cpu_pct,
            "rss_bytes": rss,
        }


def collect(pids, duration, interval, query=query_process, clock=time.monotonic, pause=time.sleep):
    epoch = clock()
    deadline = epoch + duration
    sampler = Sampler()
    report = {
        "schema": 1, "kind": "process_resources", "pids": pids,
        "clock": "monotonic_us_independent_of_request_trace",
        "identity_guard": "explicit_pid_and_lstart_not_atomic",
        "requested_duration_s": duration, "requested_interval_s": interval,
        "includes_automatic_children": False, "gpu_residency_bytes": None,
        "status": "complete", "cycles": [],
    }
    try:
        while clock() < deadline:
            cycle = {"processes": [], "complete": False, "rss_total_bytes": None}
            report["cycles"].append(cycle)
            for pid in pids:
                before = clock()
                row = query(pid)
                after = clock()
                cycle["processes"].append(sampler.accept(pid, row, before, after, epoch))
            cycle["complete"] = True
            cycle["rss_total_bytes"] = sum(p["rss_bytes"] for p in cycle["processes"])
            remaining = deadline - clock()
            if remaining > 0:
                pause(min(interval, remaining))
    except SampleError as error:
        report["status"] = str(error)
    except KeyboardInterrupt:
        report["status"] = "interrupted"
    report["observed_duration_s"] = clock() - epoch
    totals = [cycle["rss_total_bytes"] for cycle in report["cycles"] if cycle["complete"]]
    report["rss_total_observed_peak_bytes"] = max(totals, default=None)
    report["samples_per_pid"] = {
        str(pid): sum(p["pid"] == pid for c in report["cycles"] for p in c["processes"])
        for pid in pids
    }
    if report["status"] == "complete" and not totals:
        report["status"] = "no_samples"
    return report


def main(argv=None):
    parser = QuietParser(description=__doc__)
    parser.add_argument("--pid", type=int, action="append", required=True)
    parser.add_argument("--duration", type=float, default=60)
    parser.add_argument("--interval", type=float, default=1)
    parser.add_argument("--profile", choices=("release", "debug", "unknown"), default="unknown")
    parser.add_argument("--mode", choices=("A", "B", "C", "unknown"), default="unknown")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    if not 1 <= len(args.pid) <= 16 or len(set(args.pid)) != len(args.pid) or any(pid <= 0 for pid in args.pid):
        parser.error("pid")
    if not math.isfinite(args.duration) or not 0 < args.duration <= 3600:
        parser.error("duration")
    if not math.isfinite(args.interval) or args.interval < 0.1 or args.duration / args.interval > 10_000:
        parser.error("interval")
    if args.mode in ("A", "B") and len(args.pid) < 2 or args.mode == "C" and len(args.pid) != 1:
        parser.error("process set")
    try:
        with args.output.open("x", encoding="utf-8") as output:
            if platform.system() == "Darwin":
                report = collect(args.pid, args.duration, args.interval)
            else:
                report = {"schema": 1, "kind": "process_resources", "status": "unsupported_platform"}
            report.update(profile=args.profile, mode=args.mode)
            json.dump(report, output, ensure_ascii=False, indent=2)
            output.write("\n")
    except OSError:
        print("RESOURCE_OUTPUT_UNAVAILABLE")
        return 2
    if report["status"] != "complete":
        print("RESOURCE_SAMPLE_INCOMPLETE")
        return 2
    print("RESOURCE_SAMPLE_COMPLETE")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
