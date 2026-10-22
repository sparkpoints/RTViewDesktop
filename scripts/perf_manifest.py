#!/usr/bin/env python3
"""采集构建来源白名单，不记录主机名、用户名、数据路径或标识。"""
import argparse
import hashlib
import json
import platform
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def command(args):
    try:
        return subprocess.check_output(args, cwd=ROOT, stderr=subprocess.DEVNULL, text=True).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def manifest():
    return {
        "schema": 1,
        "source_commit": command(["git", "rev-parse", "HEAD"]),
        "source_tree_dirty": bool(command(["git", "status", "--porcelain"])),
        "lock_sha256": hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest(),
        "profile": "release",
        "release_settings": tomllib.loads((ROOT / "Cargo.toml").read_text())["profile"]["release"],
        "profile_note": "对应当前根 Cargo.toml；实际运行须记录覆盖环境和 features",
        "rust": command(["rustc", "--version"]),
        "cargo": command(["cargo", "--version"]),
        "os": platform.system(),
        "os_version": command(["sw_vers", "-productVersion"]),
        "architecture": platform.machine(),
        "cpu": command(["sysctl", "-n", "machdep.cpu.brand_string"]),
        "logical_cpus": command(["sysctl", "-n", "hw.logicalcpu"]),
        "physical_memory_bytes": command(["sysctl", "-n", "hw.memsize"]),
        "apple_sdk": command(["xcrun", "--show-sdk-version"]),
        "dotnet": None,  # 保留 schema 1 字段；主程序不再探测旧 .NET 环境。
        "gpu_model": None,
        "gpu_residency_bytes": None,
        "dataset": None,
        "note": "null 表示未采集；数据仅通过外部 case 别名关联，不扫描患者文件",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(manifest(), output, ensure_ascii=False, indent=2)
        output.write("\n")
    print("构建来源清单已写入；未读取测试数据")


if __name__ == "__main__":
    main()
