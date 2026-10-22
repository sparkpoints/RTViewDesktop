#!/bin/bash
# 本机 GPUI 桌面打包；不覆盖旧 Avalonia 或已有 GPUI 发行物。
# 用法：MACOSX_DEPLOYMENT_TARGET=12.0 [ADHOC_SIGN=1] ./scripts/make_app.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
APP_NAME="RTView-Hybrid"
BUNDLE_NAME="RTView-GPUI"
DIST="$ROOT/dist"
APP="$DIST/$BUNDLE_NAME.app"
DMG="$DIST/$BUNDLE_NAME.dmg"
BIN="$ROOT/target/release/rtview-desktop"
SRC="$ROOT/assets/icon.png"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"
ADHOC_SIGN="${ADHOC_SIGN:-0}"

fail() { printf '错误：%s\n' "$*" >&2; exit 1; }
# 比较数值版本，支持 a.b / a.b.c；调用前校验输入格式。
version_gt() {
    local a b c x y z
    IFS=. read -r a b c <<< "$1"
    IFS=. read -r x y z <<< "$2"
    a=$((10#$a)); b=$((10#${b:-0})); c=$((10#${c:-0}))
    x=$((10#$x)); y=$((10#${y:-0})); z=$((10#${z:-0}))
    (( a > x || (a == x && b > y) || (a == x && b == y && c > z) ))
}
[[ "$(uname -s)" = "Darwin" ]] || fail '此脚本只支持 macOS 本机构建。'
[[ "$MACOSX_DEPLOYMENT_TARGET" =~ ^[0-9]{1,2}\.[0-9]{1,2}(\.[0-9]{1,2})?$ ]] ||
    fail 'MACOSX_DEPLOYMENT_TARGET 必须为数值版本，如 12.0 或 13.0。'
if version_gt 12.0 "$MACOSX_DEPLOYMENT_TARGET"; then
    fail '当前最低构建验证目标为 12.0，不宣称未经验证的 macOS 11 支持。'
fi
[[ "$ADHOC_SIGN" = 0 || "$ADHOC_SIGN" = 1 ]] || fail 'ADHOC_SIGN 只能为 0 或 1。'
[ -z "${CARGO_BUILD_TARGET:-}" ] || fail '不支持 CARGO_BUILD_TARGET；请取消该变量以构建本机桌面。'
[ ! -L "$DIST" ] || fail 'dist 是符号链接，拒绝写入未知输出目录。'
for tool in cargo otool sips iconutil hdiutil plutil awk; do
    command -v "$tool" >/dev/null 2>&1 || fail "缺少 macOS 打包工具 $tool。"
done
if [ "$ADHOC_SIGN" = 1 ]; then
    command -v codesign >/dev/null 2>&1 || fail '缺少 codesign。'
fi
[ -f "$SRC" ] || fail "缺少图标 $SRC。"
check_outputs() {
    for output in "$APP" "$DMG"; do
        if [ -e "$output" ] || [ -L "$output" ]; then
            fail "输出已存在：$output；请先自行归档/移动，脚本不会删除或覆盖。"
        fi
    done
}
check_outputs
mkdir -p "$DIST"
TMP="$(mktemp -d "$DIST/.rtview-gpui.XXXXXX")"
cleanup() { rm -rf -- "$TMP"; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf '[1/5] 构建 rtview-desktop（最低构建目标 %s）...\n' "$MACOSX_DEPLOYMENT_TARGET"
# 固定根 target，不能从旧 rust-core/target 或 .NET 发行目录取文件。
CARGO_TARGET_DIR="$ROOT/target" cargo build -p rtview-desktop --release --locked
[ -x "$BIN" ] || fail "未找到 $BIN；请检查 Cargo 的 build.target 配置。"

printf '[2/5] 检查实际原生链接与 Mach-O 最低系统要求...\n'
otool -L "$BIN" > "$TMP/linked-libraries.txt"
otool -l "$BIN" > "$TMP/load-commands.txt"
# 输出实际链接记录供维护者核对；不要把依赖源码核对当作二进制验证。
while IFS= read -r line; do printf '%s\n' "$line"; done < "$TMP/linked-libraries.txt"
DEPENDENCY_COUNT=0
BAD_DEPENDENCY=0
while IFS= read -r line; do
    if [[ "$line" =~ ^[[:space:]]+(.+)[[:space:]]\(compatibility[[:space:]]version ]]; then
        dependency="${BASH_REMATCH[1]}"
        DEPENDENCY_COUNT=$((DEPENDENCY_COUNT + 1))
        case "$dependency" in
            /usr/lib/*|/System/Library/*) ;;
            *)
                printf '非系统原生依赖：%s\n' "$dependency" >&2
                BAD_DEPENDENCY=1
                ;;
        esac
    fi
done < "$TMP/linked-libraries.txt"
[ "$DEPENDENCY_COUNT" -gt 0 ] || fail '无法解析 otool -L 的依赖；未执行有效链接验证。'
[ "$BAD_DEPENDENCY" = 0 ] ||
    fail '检测到非系统 dylib/framework（含 @rpath 等）。需审查复制与重定位方案；不复制旧 .NET 库，不生成不完整发行包。'
awk '
    $1 == "cmd" { command = $2 }
    command == "LC_BUILD_VERSION" && $1 == "minos" { print $2 }
    command == "LC_VERSION_MIN_MACOSX" && $1 == "version" { print $2 }
' "$TMP/load-commands.txt" > "$TMP/minimum-versions.txt"
[ -s "$TMP/minimum-versions.txt" ] || fail '没有读到 Mach-O 最低系统版本，拒绝宣称兼容性。'
while IFS= read -r minimum; do
    [[ "$minimum" =~ ^[0-9]{1,2}\.[0-9]{1,2}(\.[0-9]{1,2})?$ ]] || fail "无法解析最低系统版本 $minimum。"
    printf 'Mach-O 记录的最低系统：%s；bundle 目标：%s\n' "$minimum" "$MACOSX_DEPLOYMENT_TARGET"
    if version_gt "$minimum" "$MACOSX_DEPLOYMENT_TARGET"; then
        fail "依赖/二进制要求 macOS $minimum，高于当前目标。请提高 MACOSX_DEPLOYMENT_TARGET 后重新构建；还需实机验证。"
    fi
done < "$TMP/minimum-versions.txt"

printf '[3/5] 生成图标并组装直接 Rust 入口...\n'
ICONSET="$TMP/$APP_NAME.iconset"
mkdir -p "$ICONSET"
for size in 16 32 64 128 256 512; do
    sips -z "$size" "$size" "$SRC" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
done
for size in 16 32 128 256 512; do
    double=$((size * 2))
    sips -z "$double" "$double" "$SRC" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$TMP/$APP_NAME.icns"
DMG_ROOT="$TMP/dmg-root"
STAGED_APP="$DMG_ROOT/$BUNDLE_NAME.app"
mkdir -p "$STAGED_APP/Contents/MacOS" "$STAGED_APP/Contents/Resources"
cp "$BIN" "$STAGED_APP/Contents/MacOS/rtview-desktop"
cp "$TMP/$APP_NAME.icns" "$STAGED_APP/Contents/Resources/$APP_NAME.icns"
chmod +x "$STAGED_APP/Contents/MacOS/rtview-desktop"
# Kit 图标与 Metal 着色器由锁定的原生依赖嵌入；入口需注册 Kit Assets。
# 不创建 launcher，不写端口，不放入 adapter/.NET/runtime。
cat > "$STAGED_APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>$APP_NAME</string>
    <key>CFBundleDisplayName</key><string>$APP_NAME</string>
    <key>CFBundleIdentifier</key><string>com.rtview.hybrid</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleExecutable</key><string>rtview-desktop</string>
    <key>CFBundleIconFile</key><string>$APP_NAME</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
</dict>
</plist>
PLIST
plutil -lint "$STAGED_APP/Contents/Info.plist"
if [ "$ADHOC_SIGN" = 1 ]; then
    printf '执行可选本地 ad-hoc 签名（不是外部证书签名或公证）...\n'
    codesign --force --sign - "$STAGED_APP"
    codesign --verify --strict --verbose=2 "$STAGED_APP"
else
    printf '未请求 bundle 签名；正式签名、公证与发布不在此脚本范围。\n'
fi

printf '[4/5] 生成独立 GPUI DMG...\n'
hdiutil create -volname "$APP_NAME" -srcfolder "$DMG_ROOT" -format UDZO "$TMP/$BUNDLE_NAME.dmg" >/dev/null
# 临近安装输出再次检查；mv -n 防止覆盖其间新出现的同名产物。
check_outputs
mv -n "$STAGED_APP" "$DIST/"
[ ! -e "$STAGED_APP" ] || fail 'app 输出未移动；目标可能已出现，请检查并保留现有文件。'
mv -n "$TMP/$BUNDLE_NAME.dmg" "$DIST/"
[ ! -e "$TMP/$BUNDLE_NAME.dmg" ] || fail 'DMG 输出未移动；app 已保留，请检查目标冲突。'
printf '[5/5] 完成本机打包：\n%s\n%s\n' "$APP" "$DMG"
printf '双击 app 或直接运行 Contents/MacOS/rtview-desktop；无服务/.NET。\n最低版本实机运行、医学结果及交互仍需另外验收。\n'
