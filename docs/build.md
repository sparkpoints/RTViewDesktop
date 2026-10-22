# 构建与打包

本文针对根 Cargo workspace 的 pre1 GPUI 迁移，不再以旧 `rust-core/target/` 或 Avalonia 发布目录作为默认桌面构建源。

## 0. 独立源码交付

本目录有自己的 Git 仓库、源码、配置和资源，不依赖原项目目录或其 `target/`。来源清单见 `docs/source/README.md`；执行状态以 `TASKS.md` 的 v2 部分为准。测试患者数据不随源码交付。

在本目录执行下述构建/运行命令即可。为保持源码目录没有编译产物，可先设置 `export CARGO_TARGET_DIR="$(mktemp -d)"`；后续二进制路径相应改为 `$CARGO_TARGET_DIR/release/rtview-desktop`。不设置则 Cargo 正常使用本目录的 `target/`。依赖下载/编译缓存可以来自标准 Cargo 缓存，不能使用原工程的构建产物作为独立性证据。

可选本地测量使用 `RTVIEW_TEST_DATA` 指定外部目录；默认自动测试不会读取该数据。旧专用 ignored 用例分别使用 `RTVIEW_DOSE_TEST_DATA`（含 RD）和 `RTVIEW_MULTI_RT_TEST_DATA`（固定 1 RS + 1 RP + 3 RD），不能当作三组任意数据的通用测试。显式运行缺少输入会失败，而不是假记“通过”。患者运行日志/CSV/截图只存 Git 外，公开报告仅保留脱敏摘要。

## 1. 环境与依赖

- 使用当前稳定 Rust / Cargo。桌面包使用 Rust 2024 edition（语言基线至少 Rust 1.85）；该语言基线不是完整依赖的最低版本承诺，具体以锁定依赖的构建要求为准。
- macOS 构建需要 Apple SDK、链接工具和 Metal 构建工具；优先安装完整 Xcode 并正确选择开发目录。上游若启用运行时着色器编译，具体工具需求以锁定特性为准。
- GPUI Kit 固定为 `=0.7.3`，使用 upstream 默认后端，根 `Cargo.lock` 固定实际传递依赖。不要为绕过编译失败而盲目升级 Kit 或切换 GPUI Fast。
- 主 workspace 仅包含 `rtview-core` 和 `rtview-desktop`，不需要协议代码生成或 `protoc`。
- 桌面不需要 .NET、Python 或独立后端服务。Python 用于可选开发/观测工具，图标生成另需 Pillow；旧系统已归档，见 `backup/README.md`。

## 2. 构建与运行

推荐使用根目录构建脚本，默认构建 GPUI 桌面 release（自动包含 core 依赖），不启动应用、不运行测试，也不生成 `.app` / DMG：

```bash
./build.sh
./build.sh --debug
./build.sh -- --jobs 4
./build.sh --debug -- --features visual-test
./build.sh --help
```

脚本可从任意工作目录通过其路径调用，始终在仓库根目录执行 Cargo；固定使用 `--locked`，保留 `CARGO_TARGET_DIR` 等环境配置。默认产物为 `target/release/rtview-desktop`，debug 为 `target/debug/rtview-desktop`；自定义输出目录或目标平台时以 Cargo 配置为准。macOS 发行打包继续使用第 4 节的 `scripts/make_app.sh`。

手动构建与运行命令如下，在仓库根目录执行：

```bash
cargo build -p rtview-core --release --locked
cargo build -p rtview-desktop --release --locked
cargo run -p rtview-desktop --release --locked
# 或使用脚本透传参数
./run-gui.sh --demo
./run-gui.sh --folder "/path/to/dicom"
```

可执行文件位于根 `target/release/rtview-desktop`；`rtview-core` 是库，没有独立服务二进制。首次下载/构建 GPUI 的耗时不是应用运行性能指标。

### 当前 UI 结构与演示入口

桌面包含概览 / 结构 / 剂量+DVH / 3D / 数据五工作区，左侧栏独立为患者信息 / 显示集 / 等剂量三子页；显示集有引用链树、ROI 三态勾选及父节点批量控制。旧 Avalonia UI、专用 gRPC adapter 和协议已移入 `backup/`，不属于主 workspace，也不进入 GPUI `.app`。

macOS 原生屏幕顶部菜单使用锁定 `gpui-pre 0.3.9` 的 `App::set_menus`，无窗口内 `AppMenuBar`；`set_app_menus` 不是原生路径。首个 RTView 系统应用菜单含退出，另有 File（导入 DICOM Cmd+O / Close Patient Cmd+Shift+W / Quit Cmd+Q）、View（2D Cmd+1 / 3D Cmd+2 / DVH Cmd+3 / Reset Cmd+0）、Tools（Fit All / Fit Selected / 取消任务）、Language（中文 / English）。按状态更新 checked/disabled，禁用时快捷键可能不显示；操作与关闭患者的数据/缓存失效边界见 [RUN.md](RUN.md#原生菜单与关闭患者)。菜单工程没有引入新依赖或医学算法改动。

E1 只移除工具栏 demo 按钮和空研究提示中的 UI 演示引导，CLI `--demo` / `--smoke-dir`、`StudySession::demo` / `load_demo` / `inject_demo` 及全部现有测试仍保留；上方 `./run-gui.sh --demo` 仍是合成演示入口，不提供患者或临床证据。

## 3. 测试与迁移验收

```bash
cargo test -p rtview-core --locked
cargo test -p rtview-desktop --locked
```

建议顺序执行，避免并行 Cargo 争用同一构建锁。单元测试通过不等于 UI、医学数据或发行包已经验收，还需：

1. 启动 `--demo`，检查窗口、三视图、DVH、轮廓线框与基本交互。
2. 用真实但合法的匿名 DICOM 样本检查导入、多套 RT 对象选择、无剂量情形与失败后的状态恢复。
3. 对照原有结果检查方位、剂量单位、有效 DVH 体积、导出内容以及异步计算取消/过期结果处理。
4. 从 `.app` 直接运行，核对图标、嵌入资源、原生动态链接和最低系统要求；在实际最低版本设备验证。
5. Windows/Linux 需要各自原生构建与运行验证，不能从 macOS 测试外推。

### 自动冒烟

`--smoke-dir <已存在的空目录>` 在真实窗口上按固定顺序驱动一次流程，无需人工点击：等待三视图加载 → 切线框并请求投影 → 切 DVH 并计算 → 打开统计窗口 → 写出 `dvh_stats.csv` → 退出。每个阶段写出 `stage-N.ready` 标记（含 `frames`/`curves` 计数），全部完成才以 exit 0 结束，超时或断言失败以非 0 退出。

```bash
SMOKE="$(mktemp -d)"
target/release/rtview-desktop --smoke-dir "$SMOKE"   # 或 bundle 内同名二进制
ls "$SMOKE"
```

RT-001.5c runner 会先构建，再运行 release synthetic 冒烟并检查有限产物与缓存冷热 trace；输出目录必须不存在：

```bash
python3 -I scripts/run_smoke.py --output /tmp/rtview-smoke-run --repeats 3 --timeout 120
```

`--repeats` 限制为 1–100，`--timeout` 限制为 1–180 秒（仅冒烟运行时间；构建最多 600 秒）。报告不包含患者输入，为兼容 schema 1，已归档的 legacy adapter 保留 `SKIPPED` 字段（原因 `archived_not_in_workspace`），不会参与执行。使用 `--features visual-test` 构建时，直接冒烟命令额外用 GPU 抓取 `stage-{0,1,3}.png`；该 feature 启用 `gpui-kit/test-support`，只用于验证，不进入发行包。输出目录必须已存在且为空，写入使用 `create_new`，不会覆盖已有文件；目录内是演示数据的产物，不能作为临床或性能证据。

当前验证记录见 [RUN.md](RUN.md)。2026-10-19 D/E 工程完成，`cargo test -p rtview-desktop --locked` 为库 131 passed / 0 failed / 1 ignored、CLI 5 passed，`git diff --check` 通过；本轮没有新 release/Smoke、真实 macOS 菜单点击、中英截图、患者或性能验收。`RUN.md` 的 2026-10-12 数字为历史记录，不覆盖当前改动。没有实测的指标、平台和步骤保留“未验证”，不填写本轮性能前后数字；既有测量口径见 [Local DVH](docs/performance/rt006-local-dvh.md)、[Metal WW/WL PoC](docs/performance/rt010-metal-wwl.md)、[Metal DVH PoC](docs/performance/rt011-metal-dvh.md)。

## 4. macOS `.app` 与 DMG

```bash
./scripts/make_app.sh
# 如果实际依赖要求更高版本，可显式指定，plist 与构建保持一致
MACOSX_DEPLOYMENT_TARGET=13.0 ./scripts/make_app.sh
```

脚本执行 `cargo build -p rtview-desktop --release --locked`，固定从根 `target/release/rtview-desktop` 取二进制，生成：

```text
dist/RTView-GPUI.app/
  Contents/Info.plist
  Contents/MacOS/rtview-desktop
  Contents/Resources/RTView-Hybrid.icns
dist/RTView-GPUI.dmg
```

显示产品名仍为 **RTView-Hybrid**，bundle identifier 仍为 `com.rtview.hybrid`；文件名使用 `RTView-GPUI`，避免覆盖旧 `dist/RTView-Hybrid.app`、`.dmg` 和 `RTView-Hybrid-GUI/`。既有 GPUI 输出也会触发拒绝覆盖；请自行归档/移动后再打包。不要同时安装两个相同 bundle identifier 的版本并据此判断 Launch Services 行为。

### 链接、资源与最低系统检查

- 脚本读取 `otool -L` 的实际输出，仅接受 `/usr/lib/` 与 `/System/Library/` 下的系统依赖；非系统路径（包括 `@rpath`、`@loader_path`、`@executable_path`）会明确报错。需要另行审查并实现依赖复制/重定位后才能分发，不会靠复制旧 `.NET` dylib 假装完整。
- 脚本读取 `otool -l` 的 `LC_BUILD_VERSION` / `LC_VERSION_MIN_MACOSX`，拒绝实际最低版本高于 `MACOSX_DEPLOYMENT_TARGET` 的产物。默认是 **12.0 构建验证目标**，不是未经验证的 macOS 11 支持承诺；`LSMinimumSystemVersion` 与此目标一致。
- Kit 默认原生图标以及上游 Metal 着色器由依赖嵌入。默认图标仍须应用入口注册 `Assets`；产品 `.icns` 由 `assets/icon.png` 转换。打包不引入 Python 解释器、.NET runtime、服务端口或 launcher。
- iconset 和装配中间文件放在脚本自行创建的 `mktemp` 目录，退出时只清理该目录；旧发行物不会被脚本删除。

### 签名与分发

默认不使用外部证书、不公证、不发布。若本机运行需要 ad-hoc 签名，可选择：

```bash
ADHOC_SIGN=1 ./scripts/make_app.sh
```

这只执行本地 `codesign --sign -` 并验证签名，不是 Developer ID 签名或 Apple 公证，不保证下载后的 Gatekeeper 放行。正式分发需要另外批准的签名、公证及兼容性流程；不建议用全局禁用 Gatekeeper 作为解决办法。

## 5. 旧版归档

旧 C#/Avalonia 客户端、解决方案、专用 gRPC adapter、协议及两个启动脚本统一移入 [`backup/`](backup/README.md)，不参与上述构建和测试。归档脚本保留原 workspace 命令，不能直接用于当前布局；如需恢复旧版，需单独整理构建环境、清单和锁文件。本次源码归档不代表旧系统的医学或性能退役门禁已全部通过。

## 6. 可选图标开发

新 `assets/icon.png` 和 `assets/icon.ico` 是已有合法项目图标的逐字节复制。无需重生成即可运行或打包。

```bash
# 仅开发者需要 Python 与 Pillow；不写旧 Avalonia Assets
python3 -I scripts/gen_icon.py
```

脚本只输出根 `assets/` 的图标，Python 不属于纯 Rust 桌面运行依赖。
