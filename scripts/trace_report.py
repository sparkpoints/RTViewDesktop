#!/usr/bin/env python3
"""严格解析有界 GPUI trace；只输出白名单数值、静态枚举及 nearest-rank 统计。"""
import argparse
import collections
import json
import math
from pathlib import Path

MAX_BYTES = 64 * 1024 * 1024
MAX_EVENTS = 100_000
OUTCOMES = ("committed", "failed", "cancelled", "superseded", "rejected", "panicked", "stale", "pending_dropped", "abandoned")
PHASES = ("request", "enqueue", "start", "compute_done", "worker_done", "commit", "first_curve", "paint", "frame_callback", "terminal")
DIAGNOSTICS = ("worker_panic", "stale_result", "result_dropped", "pending_dropped", "image_hit", "image_miss", "geometry_hit", "geometry_miss")
VALUES = ("image_bytes", "geometry_bytes", "pending", "running")
STAGES = frozenset(PHASES + DIAGNOSTICS + VALUES)
EVENT_FIELDS = frozenset(("request", "lane", "generation", "revision", "elapsed_us", "stage", "outcome", "value"))
PAIRS = {
    "request_to_commit_ms": ("request", "commit"),
    "enqueue_to_start_ms": ("enqueue", "start"),
    "start_to_compute_done_ms": ("start", "compute_done"),
    "compute_done_to_commit_ms": ("compute_done", "commit"),
    "start_to_worker_done_ms": ("start", "worker_done"),
    "request_to_first_curve_ms": ("request", "first_curve"),
    "request_to_paint_ms": ("request", "paint"),
    "commit_to_paint_ms": ("commit", "paint"),
    "paint_to_frame_callback_ms": ("paint", "frame_callback"),
}


class TraceError(Exception):
    pass


class QuietParser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "TRACE_ARGUMENT_INVALID\n")


def unsigned(value, maximum=(1 << 64) - 1):
    return type(value) is int and 0 <= value <= maximum


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise TraceError("duplicate_json_key")
        result[key] = value
    return result


def load_records(path, max_events=MAX_EVENTS):
    try:
        with Path(path).open("rb") as source:
            raw = source.read(MAX_BYTES + 1)
        if len(raw) > MAX_BYTES:
            raise TraceError("input_limit")
        lines = raw.decode("utf-8").splitlines()
        if not 2 <= len(lines) <= max_events + 2:
            raise TraceError("record_count")
        return [json.loads(line, object_pairs_hook=unique_object) for line in lines]
    except (OSError, UnicodeError, ValueError, RecursionError):
        raise TraceError("input_unavailable_or_invalid") from None


def statistics(samples):
    ordered = sorted(samples)
    n = len(ordered)
    return {
        "n": n,
        "p50": ordered[math.ceil(0.50 * n) - 1] if n else None,
        "p95": ordered[math.ceil(0.95 * n) - 1] if n else None,
    }


def validate_request(events):
    identity = {(e["lane"], e["generation"], e["revision"]) for e in events}
    if len(identity) != 1:
        raise TraceError("identity_conflict")
    stages = collections.defaultdict(list)
    for event in events:
        stages[event["stage"]].append(event)
    if len(stages["request"]) != 1 or len(stages["terminal"]) != 1:
        raise TraceError("missing_or_duplicate_boundary")
    for phase in PHASES:
        if len(stages[phase]) > 1:
            raise TraceError("duplicate_phase")
    times = {phase: values[0]["elapsed_us"] for phase, values in stages.items() if phase in PHASES and values}
    if any(e["elapsed_us"] < times["request"] for e in events):
        raise TraceError("stage_before_request")
    # 文件顺序不用于推断因果；worker_done 和 UI commit 之间没有固定先后。
    predecessors = {
        "start": "enqueue", "compute_done": "start", "worker_done": "start",
        "first_curve": "start", "paint": "commit", "frame_callback": "paint",
    }
    for end, begin in predecessors.items():
        if end in times and (begin not in times or times[end] < times[begin]):
            raise TraceError("invalid_lifecycle")
    if "enqueue" in times and "start" not in times and not stages["pending_dropped"]:
        raise TraceError("unfinished_queued_job")
    if "start" in times and "worker_done" not in times:
        raise TraceError("unfinished_worker")
    if "compute_done" in times and times["worker_done"] < times["compute_done"]:
        raise TraceError("invalid_lifecycle")
    outcome = stages["terminal"][0]["outcome"]
    if "commit" in times:
        if "enqueue" in times and "compute_done" not in times:
            raise TraceError("missing_compute_done")
        if "compute_done" in times and times["commit"] < times["compute_done"]:
            raise TraceError("invalid_lifecycle")
        if "first_curve" in times and times["commit"] < times["first_curve"]:
            raise TraceError("invalid_lifecycle")
    if outcome == "committed" and ("commit" not in times or times["terminal"] < times["commit"]):
        raise TraceError("missing_or_invalid_commit")
    if outcome == "rejected" and any(stage in times for stage in ("enqueue", "start", "commit")):
        raise TraceError("rejected_was_scheduled")
    if stages["image_hit"] and (stages["image_miss"] or "enqueue" in times):
        raise TraceError("invalid_cache_shortcut")
    if stages["geometry_hit"] and stages["geometry_miss"]:
        raise TraceError("contradictory_cache_lookup")
    return stages, times, outcome


def summarize(samples):
    return {name: statistics([s["timings"][name] for s in samples if s["timings"][name] is not None]) for name in PAIRS}


def analyze(records):
    if len(records) < 2 or len(records) > MAX_EVENTS + 2:
        raise TraceError("record_count")
    header, footer = records[0], records[-1]
    if type(header) is not dict or set(header) != {"schema", "clock", "present"} or type(header["schema"]) is not int or header != {"schema": 1, "clock": "monotonic_us", "present": None}:
        raise TraceError("invalid_header")
    if type(footer) is not dict or set(footer) != {"footer", "events", "overflow"} or footer["footer"] is not True or not unsigned(footer["events"]) or not unsigned(footer["overflow"]):
        raise TraceError("missing_or_invalid_footer")
    if footer["events"] != len(records) - 2:
        raise TraceError("footer_count_mismatch")
    if footer["overflow"]:
        raise TraceError("overflow")
    requests = collections.defaultdict(list)
    numeric = {stage: [] for stage in VALUES}
    for event in records[1:-1]:
        if type(event) is not dict or set(event) != EVENT_FIELDS:
            raise TraceError("invalid_event_fields")
        if not all(unsigned(event[key]) for key in ("request", "lane", "generation", "revision")) or not event["request"] or not unsigned(event["elapsed_us"], (1 << 128) - 1):
            raise TraceError("invalid_event_number")
        stage, outcome, value = event["stage"], event["outcome"], event["value"]
        if type(stage) is not str or stage not in STAGES:
            raise TraceError("invalid_stage")
        if stage == "terminal":
            if type(outcome) is not str or outcome not in OUTCOMES or value is not None:
                raise TraceError("invalid_terminal")
        elif outcome is not None or (value is not None and (stage not in VALUES or not unsigned(value))):
            raise TraceError("invalid_event_value")
        if stage in VALUES and value is not None:
            numeric[stage].append(value)
        requests[event["request"]].append(event)
    outcomes = dict.fromkeys(OUTCOMES, 0)
    diagnostics = dict.fromkeys(DIAGNOSTICS, 0)
    exclusions = dict.fromkeys(("worker_panic", "stale_result", "result_dropped", "pending_dropped"), 0)
    samples = []
    for request, events in sorted(requests.items()):
        stages, times, outcome = validate_request(events)
        outcomes[outcome] += 1
        for stage in DIAGNOSTICS:
            diagnostics[stage] += len(stages[stage])
        excluded = [stage for stage in exclusions if stages[stage]]
        if outcome != "committed":
            continue
        if excluded:
            for stage in excluded:
                exclusions[stage] += 1
            continue
        timings = {}
        for name, (begin, end) in PAIRS.items():
            timings[name] = (times[end] - times[begin]) / 1000 if begin in times and end in times else None
        samples.append({
            "request": request, "lane": events[0]["lane"],
            "generation": events[0]["generation"], "revision": events[0]["revision"],
            "path": "image_hit" if stages["image_hit"] else "worker" if "enqueue" in times else "direct",
            "timings": timings,
        })
    lane_samples = {events[0]["lane"]: [] for events in requests.values()}
    for sample in samples:
        lane_samples[sample["lane"]].append(sample)
    lanes = {str(lane): summarize(lane_samples[lane]) for lane in sorted(lane_samples)}
    paths = {path: summarize([s for s in samples if s["path"] == path]) for path in ("worker", "image_hit", "direct")}
    return {
        "schema": 1, "kind": "request_trace_report", "status": "complete",
        "event_count": footer["events"], "request_count": len(requests),
        "success_count": len(samples), "outcomes": outcomes, "diagnostic_events": diagnostics,
        "committed_excluded_by_diagnostic": exclusions,
        "quantile": "nearest_rank", "time_unit": "ms", "present": None,
        "timings": summarize(samples), "lanes": lanes, "paths": paths, "samples": samples,
        "observed_numeric_snapshots": {stage: {"n": len(values), "max": max(values, default=None)} for stage, values in numeric.items()},
    }


def analyze_benchmark(records):
    if not 2 <= len(records) <= 300_002:
        raise TraceError("record_count")
    header, footer = records[0], records[-1]
    scenarios = ("slice", "slice_isodose", "dvh")
    if type(header) is not dict or not unsigned(header.get("iterations")) or not 1 <= header["iterations"] <= 100_000:
        raise TraceError("invalid_benchmark_header")
    iterations = header["iterations"]
    expected = {
        "schema": 1, "kind": "cpu_benchmark", "fixture": "synthetic-coordinate-gradient",
        "warmup": 100, "iterations": iterations, "clock": "monotonic_ns",
        "sample_scope": "compute_call_including_checksum", "scenarios": list(scenarios),
    }
    if header != expected or any(type(header.get(key)) is not int for key in ("schema", "warmup")):
        raise TraceError("invalid_benchmark_header")
    if type(footer) is not dict or set(footer) != {"footer", "samples"} or footer["footer"] is not True or not unsigned(footer["samples"]) or footer["samples"] != iterations * 3 or len(records) - 2 != footer["samples"]:
        raise TraceError("missing_or_invalid_benchmark_footer")
    samples = {scenario: {} for scenario in scenarios}
    for row in records[1:-1]:
        if type(row) is not dict or set(row) != {"scenario", "sample", "elapsed_ns"}:
            raise TraceError("invalid_benchmark_sample")
        scenario, index, elapsed = row["scenario"], row["sample"], row["elapsed_ns"]
        if type(scenario) is not str or scenario not in samples or not unsigned(index) or index >= iterations or not unsigned(elapsed, (1 << 128) - 1):
            raise TraceError("invalid_benchmark_sample")
        if index in samples[scenario]:
            raise TraceError("duplicate_benchmark_sample")
        samples[scenario][index] = elapsed
    if any(len(values) != iterations for values in samples.values()):
        raise TraceError("missing_benchmark_samples")
    result = {}
    for scenario, values in samples.items():
        elapsed = [values[index] for index in range(iterations)]
        result[scenario] = {**statistics([value / 1_000_000 for value in elapsed]), "samples_ns": elapsed}
    return {
        "schema": 1, "kind": "cpu_benchmark_report", "status": "complete",
        "fixture": "synthetic-coordinate-gradient", "warmup": 100, "iterations": iterations,
        "sample_scope": "compute_call_including_checksum", "quantile": "nearest_rank",
        "time_unit": "ms", "application_cache": "not_applicable", "scenarios": result,
    }


def main(argv=None):
    parser = QuietParser(description=__doc__)
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--kind", choices=("trace", "benchmark"), default="trace")
    args = parser.parse_args(argv)
    try:
        with args.output.open("x", encoding="utf-8") as output:
            try:
                if args.kind == "benchmark":
                    report = analyze_benchmark(load_records(args.input, 300_000))
                else:
                    report = analyze(load_records(args.input))
            except TraceError as error:
                kind = "cpu_benchmark_report" if args.kind == "benchmark" else "request_trace_report"
                report = {"schema": 1, "kind": kind, "status": "incomplete", "reason": str(error)}
            json.dump(report, output, ensure_ascii=False, indent=2, allow_nan=False)
            output.write("\n")
    except OSError:
        print("TRACE_OUTPUT_UNAVAILABLE")
        return 2
    if report["status"] != "complete":
        print("TRACE_REPORT_INCOMPLETE")
        return 2
    print("TRACE_REPORT_COMPLETE")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
