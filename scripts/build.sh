#!/bin/bash
# 默认构建纯 Rust GPUI 桌面；不启动应用、不运行测试、不打包旧 UI。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
PROFILE=release

usage() {
    printf '%s\n' \
        '用法：./build.sh [--release | --debug] [-- <Cargo build 参数>]' \
        '' \
        '默认：构建 rtview-desktop release 版本，固定使用 --locked。' \
        '  --release  优化构建（默认）' \
        '  --debug    开发构建' \
        '  -h, --help 显示帮助' \
        '' \
        '示例：' \
        '  ./build.sh' \
        '  ./build.sh --debug' \
        '  ./build.sh -- --jobs 4' \
        '  ./build.sh --debug -- --features visual-test' \
        '' \
        '保留 CARGO_TARGET_DIR 等 Cargo 环境配置。' \
        'macOS .app / DMG 打包请使用 ./scripts/make_app.sh。'
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --release) PROFILE=release; shift ;;
        --debug) PROFILE=debug; shift ;;
        -h|--help) usage; exit 0 ;;
        --) shift; break ;;
        *) printf '错误：未知选项 %s；使用 --help 查看用法，Cargo 参数请放在 -- 后。\n' "$1" >&2; exit 2 ;;
    esac
done

command -v cargo >/dev/null 2>&1 || { printf '错误：未找到 cargo，请先安装 Rust 工具链。\n' >&2; exit 1; }
cd "$ROOT"
BUILD_ARGS=(build -p rtview-desktop --locked)
if [ "$PROFILE" = release ]; then
    BUILD_ARGS+=(--release)
fi
printf '构建 rtview-desktop（%s，--locked）...\n' "$PROFILE"
exec cargo "${BUILD_ARGS[@]}" "$@"
