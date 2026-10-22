#!/usr/bin/env python3
"""先构建再运行有界 synthetic GPUI 冒烟，输出脱敏摘要。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
MAX_REPEATS = 100
MAX_TIMEOUT = 180
MAX_ARTIFACTS = 16
MAX_ARTIFACT_BYTES = 64 * 1024 * 1024


class SmokeError(Exception):
    pass


class QuietParser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "SMOKE_ARGUMENT_INVALID\n")


def cache_evidence(report, repeats):
    samples = report.get("samples")
    if type(samples) is not list:
        raise SmokeError("trace_samples_missing")
    counts = {str(lane): {"worker_miss": 0, "image_hit": 0} for lane in (1, 2, 3)}
    slice_samples = 0
    for sample in samples:
        if type(sample) is not dict:
            raise SmokeError("trace_sample_invalid")
        lane, path = sample.get("lane"), sample.get("path")
        if type(lane) is not int:
            raise SmokeError("trace_sample_invalid")
        if str(lane) not in counts:
            continue
        slice_samples += 1
        if path == "worker":
            counts[str(lane)]["worker_miss"] += 1
        elif path == "image_hit":
            counts[str(lane)]["image_hit"] += 1
        else:
            raise SmokeError("unexpected_slice_cache_path")
    for values in counts.values():
        if values != {"worker_miss": 1, "image_hit": repeats}:
            raise SmokeError("cache_cold_hot_mismatch")
    if slice_samples != 3 * (repeats + 1):
        raise SmokeError("slice_request_count_mismatch")
    return counts, slice_samples


def validate_artifacts(smoke_dir, trace_path, analyzed_path, repeats):
    expected = {f"stage-{stage}.ready" for stage in range(6)} | {"dvh_stats.csv"}
    actual = {path.name for path in smoke_dir.iterdir()}
    if actual != expected:
        raise SmokeError("smoke_artifact_set_mismatch")
    paths = [*smoke_dir.iterdir(), trace_path, analyzed_path]
    if len(paths) > MAX_ARTIFACTS:
        raise SmokeError("artifact_count_limit")
    for path in paths:
        if not path.is_file() or path.stat().st_size > MAX_ARTIFACT_BYTES:
            raise SmokeError("artifact_size_limit")
    for stage in range(6):
        content = (smoke_dir / f"stage-{stage}.ready").read_text(encoding="utf-8")
        if not content.startswith(f"stage={stage} "):
            raise SmokeError("smoke_stage_invalid")
    csv = (smoke_dir / "dvh_stats.csv").read_bytes()
    if not csv or b"\x00" in csv:
        raise SmokeError("smoke_csv_invalid")
    try:
        trace = json.loads(analyzed_path.read_text(encoding="utf-8"))
        if type(trace) is not dict or trace.get("status") != "complete":
            raise SmokeError("trace_incomplete")
        cache, slice_requests = cache_evidence(trace, repeats)
        summary = {
            "schema": 1,
            "kind": "bounded_synthetic_smoke",
            "status": "complete",
            "fixture": "synthetic-demo",
            "repeats_per_axis": repeats,
            "stages_completed": 6,
            "csv_bytes": len(csv),
            "trace_events": trace["event_count"],
            "slice_requests": slice_requests,
            "cache_evidence": cache,
            "request_to_commit_ms": trace["timings"]["request_to_commit_ms"],
            "present": None,
            "legacy_adapter": {"status": "SKIPPED", "reason": "archived_not_in_workspace"},
        }
    except (OSError, UnicodeError, json.JSONDecodeError, KeyError, TypeError):
        raise SmokeError("report_input_invalid") from None
    return summary, paths


def write_summary(path, summary, artifact_paths):
    payload = json.dumps(summary, ensure_ascii=False, indent=2, allow_nan=False) + "\n"
    encoded = payload.encode("utf-8")
    if len(encoded) > MAX_ARTIFACT_BYTES:
        raise SmokeError("summary_size_limit")
    with path.open("xb") as output:
        output.write(encoded)
    return hashlib.sha256(encoded).hexdigest(), len(artifact_paths) + 1


def run(argv=None):
    parser = QuietParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="尚不存在的产物目录")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args(argv)
    if not 1 <= args.repeats <= MAX_REPEATS or not 1 <= args.timeout <= MAX_TIMEOUT:
        print("SMOKE_ARGUMENT_INVALID")
        return 2
    output = args.output
    try:
        output.mkdir(parents=True, exist_ok=False)
    except OSError:
        print("SMOKE_OUTPUT_UNAVAILABLE")
        return 2
    smoke_dir = output / "smoke"
    smoke_dir.mkdir()
    trace_path = output / "trace.jsonl"
    analyzed_path = output / "trace-report.json"
    report_path = output / "report.json"
    binary = ROOT / "target" / "release" / "rtview-desktop"
    try:
        built = subprocess.run(
            ["cargo", "build", "-p", "rtview-desktop", "--release", "--locked"],
            cwd=ROOT,
            check=False,
            timeout=600,
        )
        if built.returncode != 0:
            raise SmokeError("build_failed")
        if not binary.is_file():
            raise SmokeError("release_binary_missing")
        environment = os.environ.copy()
        environment["RTVIEW_TRACE_FILE"] = str(trace_path)
        subprocess.run(
            [str(binary), "--smoke-dir", str(smoke_dir), "--smoke-cache-repeats", str(args.repeats)],
            cwd=ROOT,
            env=environment,
            check=True,
            timeout=args.timeout,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        analyzed = subprocess.run(
            [sys.executable, "-I", str(ROOT / "scripts" / "trace_report.py"), "--input", str(trace_path), "--output", str(analyzed_path)],
            cwd=ROOT,
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        if analyzed.returncode != 0:
            raise SmokeError("trace_analysis_incomplete")
        summary, artifacts = validate_artifacts(smoke_dir, trace_path, analyzed_path, args.repeats)
        digest, artifact_count = write_summary(report_path, summary, artifacts)
        if artifact_count > MAX_ARTIFACTS:
            raise SmokeError("artifact_count_limit")
        print(f"SMOKE_COMPLETE artifacts={artifact_count} report_sha256={digest}")
        return 0
    except subprocess.TimeoutExpired as error:
        reason = "build_timeout" if error.cmd and error.cmd[0] == "cargo" else "runtime_timeout"
    except subprocess.CalledProcessError:
        reason = "smoke_process_failed"
    except SmokeError as error:
        reason = str(error)
    except OSError:
        reason = "runner_io_failed"
    incomplete = {
        "schema": 1,
        "kind": "bounded_synthetic_smoke",
        "status": "incomplete",
        "reason": reason,
        "legacy_adapter": {"status": "SKIPPED", "reason": "archived_not_in_workspace"},
    }
    try:
        with report_path.open("x", encoding="utf-8") as report:
            json.dump(incomplete, report, ensure_ascii=False, indent=2)
            report.write("\n")
    except OSError:
        pass
    print(f"SMOKE_INCOMPLETE reason={reason}")
    return 2


def main():
    return run()


if __name__ == "__main__":
    raise SystemExit(main())
