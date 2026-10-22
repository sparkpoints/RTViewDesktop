#!/bin/bash
# 默认纯 Rust GPUI 桌面；参数直接透传，不启动服务、不依赖 .NET。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
exec cargo run -p rtview-desktop --release --locked -- "$@"
