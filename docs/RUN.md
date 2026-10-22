# 运行与验收

## 默认 GPUI 桌面

从仓库根目录运行：

```bash
cargo run -p rtview-desktop --release --locked
# 等价启动脚本
./run-gui.sh
# 无患者数据演示
./run-gui.sh --demo
# 导入实际 DICOM 文件夹
./run-gui.sh --folder "/absolute/path/to/dicom"
# 自动冒烟（已存在的空目录；不需要人工点击）
./run-gui.sh --smoke-dir "$(mktemp -d)"
```

脚本切换到仓库根目录。`--folder` 推荐绝对路径，避免从其他目录启动时相对路径含义改变。所有参数原样传给桌面程序。`--smoke-dir` 只用于自动验证，说明见 [build.md](build.md)。

本入口直接运行 `rtview-desktop`，不拉起后端、不等待 50051、不需要 .NET runtime。关闭窗口或使用程序退出操作即结束桌面进程。`--demo` 只适合资源与交互冒烟检查，不生成可作临床依据的结果。

## 中英语言设置

```bash
./run-gui.sh --lang en --demo
./run-gui.sh --lang cn
# 帮助与参数错误也使用所选语言，--lang 放在 --help 前后均可
cargo run -p rtview-desktop --locked -- --help --lang en
```

默认从 `~/Library/Application Support/RTView-Hybrid/settings.conf` 读取 `lang=cn` 或 `lang=en`；缺失、无效、不可读时回落中文。显式 `--lang` 仅在参数校验通过且窗口成功打开后保存；帮助/用法错误不写配置。保存失败会警告但不阻止启动。保存使用同目录临时文件与 rename，保留未知配置项/注释，拒绝以符号链接或目录作为配置文件；测试不读写真实 HOME。

语言只改变应用生成的标签、提示和统计窗口呈现，不翻译患者/计划/ROI 原名、UID、路径、单位、医学数值、CSV/sidecar 字段或机器日志标记。外部/系统/Core 错误与不透明嵌套诊断保留原文，应用包装与可识别的静态校验文案双语化。不重载研究、不重算 DVH、不清缓存、不取消任务，输入草稿保留；已开统计窗重绘并更新标题。原生确认弹窗沿用打开时的语言与原确认权限，不重建事务。D2 已接入屏幕顶部原生 Language → 中文 / English 菜单，当前语言显示勾选；切换后调用 `settings::save`，保存失败以状态提示报告，但继续使用当前选择的语言。

2026-10-19 C1—C3 集中验证：`cargo test -p rtview-desktop --locked` 为库 125 passed / 0 failed / 1 ignored、CLI 5 passed；包含配置隔离读写、语言参数顺序、原始文本保留及语言切换前后全部 6 lane、数据/帧/绘图缓存、输入和导出字节一致性。未执行本轮 release/Smoke、中英截图/人工实机视觉、患者/临床或性能验收；下方历史结果不覆盖本轮双语视觉表现。

## 原生菜单与关闭患者

macOS 使用锁定的 `gpui-pre 0.3.9` 的 `App::set_menus` 安装**屏幕顶部原生菜单**，不是窗口内 `AppMenuBar`；`set_app_menus` 不是原生菜单安装接口。首个 RTView 系统应用菜单含退出，另有：

| 菜单 | 操作与快捷键 |
| --- | --- |
| File | 导入 DICOM：Cmd+O；Close Patient：Cmd+Shift+W；Quit：Cmd+Q |
| View | 2D：Cmd+1；3D：Cmd+2；DVH：Cmd+3；Reset：Cmd+0 |
| Tools | Fit All、Fit Selected、取消任务 |
| Language | 中文、English |

当前视图/语言带 checked。可用性依据数据、加载状态、可见线框 bounds、选中且可见 ROI bounds、普通 pending 请求派生；不是所有状态都能执行所有命令。禁用项采用无 handler 的占位 action + disabled，避免 AppKit 自动验证重新启用；禁用时快捷键可能不显示。菜单模型 state 变化才更新原生菜单。

主窗根节点保留本地 action 监听，全部复用同一 `menu_command` 以保持快捷键同步语义；全局菜单 fallback 通过 defer 和主 window 弱 `Desktop` 定向路由，统计窗口在前台时命令仍作用于主界面。真实 macOS 点击、checked/禁用、快捷键与前台窗口切换仍待本轮实机验收，不能以自动回归替代。

**Close Patient 不弹确认**：取消普通 6 lane 并推进 generation，清空研究、全部派生几何、切片帧、DVH、选择、空间焦点和搜索；换用独立 `SliceCache` 隔离旧 worker 后写，延迟 `window.drop_image` 移除 atlas 项，不承诺物理 GPU 显存立即或最终释放。保留语言、布局与显示参数；已经接纳的 durable export 仍按独立冻结快照事务执行，保留其忙碌位。已开统计窗不关闭，继续观察空研究。

E1 仅移除工具栏 demo 按钮与空研究文案中的 UI 演示引导；`--demo`、`--smoke-dir`、`StudySession::demo`、`load_demo`、`inject_demo` 及全部现有测试保留。要查看合成演示，请从 CLI 启动，不再寻找窗口内演示按钮。

## 查看与分析流程

1. 通过文件夹入口或 `--folder` 加载 DICOM；在侧栏“患者信息”子页检查摘要，在“显示集”子页检查/选择对象，确认 CT、RTSTRUCT、RTPLAN、RTDOSE 属于预期检查。侧栏默认显示集，三个子页与顶部五工作区独立；收起/展开及切工作区保留子页选择。失败时先看状态/终端日志，不以残留画面判断成功。
2. 查看轴位、冠状位、矢状位；核对方位、切片位置与窗宽/窗位。三视图并非三维体渲染。
3. 新研究/结构的 ROI 默认全部隐藏，在“显示集”子页的 ROI 列表分别启用二维轮廓、三维轮廓线框及 DVH；等剂量开关、单位与数值编辑位于“等剂量”子页，仅在概览/剂量工作区适用。三维线框仅在视图实际显示、ROI 已勾选且画布尺寸有效后后台生成；同结构切换剂量保留显隐和已生成线框。切片只计算当前布局实际显示的方位，切回其他布局时按需补齐。等剂量线须核对真实数据的剂量单位，不把 dose 网格最大值当作处方剂量。
   - B1—B3（2026-10-19）侧栏三子页、引用链树及三态框均已完成工程实现。显示集按文件声明的 STRUCT→PLAN→DOSE 引用嵌套；影像仅为研究容器，未加载结构的影像引用仍待加载验证。缺失/歧义引用有占位，空引用位于未关联分支；可显式选择对象，失败/取消保留原快照，不以树位置代替引用验证。
   - 只有当前已加载 STRUCT 下显示真实 ROI；影像/STRUCT 的 2D/3D/DVH 父框覆盖全部已加载后代（包括搜索隐藏或折叠成员），分类框只覆盖筛选后的分类成员。空框=全隐藏、横线=混合、勾=全显示；混合点击全开，全开点击全关，无已加载 ROI 的框禁用。展开/收起不改变数据或任务。
   - 本轮树模型测试 6 passed，app 定向交互回归 39 passed / 0 failed / 1 ignored，含宽窄窗口/缩放、切页状态保留及树父批量。未进行本轮 Smoke/人工视觉、患者或性能验收。
   - A7b（2026-10-19）已完成工程实现；A5—A7 合并验证中 desktop 库测试为 106 passed / 0 failed / 1 ignored（真实数据用例未运行）。未运行本轮 Smoke、GUI/患者验收，以下历史窗口验证不覆盖该变更。
4. 触发 DVH 后检查曲线、统计和有效体积，再进行导出。无 RTDOSE 时不能进行剂量分析；缺少完整采样邻域的边界样本可能被排除。
5. 三维视图是 RTSTRUCT 轮廓线框：旋转、缩放和平移仅改变相机，不意味着完成了三角表面/体积重建。
6. 加载或计算期间再次切换数据，应检查旧计算结果没有覆盖新会话；该行为需要实际运行验收，不能仅凭构建通过判定。

医学算法限制见 [README.md](README.md)。临床计划验证应使用经过独立验证的软件与流程。

## 运行 macOS bundle

打包步骤见 [build.md](build.md)。输出与旧版本分开：

```bash
open dist/RTView-GPUI.app
# 在终端查看日志、传 CLI 参数
dist/RTView-GPUI.app/Contents/MacOS/rtview-desktop --demo
```

`.app` 内的执行入口直接是 Rust 桌面二进制，不能通过旧 launcher/服务端口/.NET 判断启动状态。DMG 只是本地打包产物，未默认完成外部证书签名、公证或发布。默认 12.0 是构建检查目标，不等于已在该版本系统运行验收。

## 旧版归档

旧 Avalonia UI、gRPC adapter、协议、解决方案和旧启动脚本已移入 [`backup/`](backup/README.md)。当前入口仅运行 Rust + GPUI，不需要 .NET 或 50051 服务。归档脚本保留历史 workspace 命令，不能直接用于当前目录布局，未进行归档系统重建或功能验收。下文旧版本验证记录仅反映当时结果，其中旧路径不是当前操作指引。

## 排错

| 现象 | 检查方式 |
| --- | --- |
| `--locked` 提示锁文件需要更新 | 由维护者审查根 `Cargo.lock` 与 workspace 依赖；不要直接删除锁文件 |
| Metal 编译/SDK 工具找不到 | 检查 Xcode 开发目录与对应 Metal 工具；按实际锁定依赖要求安装 |
| 图标组件缺失 | 检查桌面入口是否注册 Kit 默认 `Assets`；旧 `.NET` 原生库不解决 GPUI 图标问题 |
| 打包提示非系统 dylib | 阅读打印的实际 `otool -L` 输出，审查依赖复制/重定位方案；不要忽略后发布 |
| 打包提示最低系统过高 | 查看实际 Mach-O 最低版本，设置不低于它的 `MACOSX_DEPLOYMENT_TARGET` 并重新构建；还需最低版本实机验证 |
| 打包目标已存在 | 先自行归档/移动 `RTView-GPUI.app` 或 `.dmg`；脚本不删除/覆盖旧发行 |
| 打包时 `hdiutil ... is deprecated` 警告 | 新版 macOS 的提示，不影响产物生成；如需消除需改用 `diskutil image create`，属脚本改造而非运行错误 |
| 下载包被 Gatekeeper 阻止 | 这是签名/公证问题；本地 ad-hoc 不等于正式公证，不建议全局关闭系统安全检查 |
| 无 DVH/等剂量线 | 检查 RTDOSE 是否加载、对象选择、有效网格覆盖和算法限制；无剂量不应显示伪造结果 |

## 当前验证记录

### 2026-10-19 D/E 工程验证

D1—D2/E1 工程与 E2 文档完成；无新增依赖或医学算法改动。合并执行 `cargo test -p rtview-desktop --locked`：库 131 passed / 0 failed / 1 ignored、CLI 5 passed、doc-tests 0；`git diff --check` 通过。仅有既有 `block v0.1.6` future-incompatibility 告警。

| 项目 | 本轮状态 |
| --- | --- |
| D1—D2/E1 自动回归 | `cargo test -p rtview-desktop --locked`：库 131 passed / 0 failed / 1 ignored（需外部真实数据的用例未运行），CLI 5 passed。覆盖菜单 checked/disabled 占位及可用 action、无 tracing 的 pending 生命周期、Close Patient 拒绝全部旧 lane 结果并隔离旧缓存写入、冻结导出完成、统计窗命令路由和既有双语/布局/交互；首轮 `find`→`try_find` 断言与同步快捷键路由问题已修正后合并通过 |
| release / Smoke / `.app` / DMG | 本轮未重新构建或验证，以下历史记录不能外推至 D/E |
| 真实 macOS 原生菜单点击/快捷键/checked/disabled、统计窗前台路由、Close Patient | 本轮未实机验收；自动回归不替代 AppKit 运行表现 |
| 中英截图、宽窄窗口与人工视觉 | 本轮未验收 |
| 患者数据 / 医学 / 临床验收 | 未完成，不以合成演示或单元测试替代 |
| 真实性能 / RSS / GPU 资源释放 | 本轮未测，无前后对比数字；`drop_image` 只承诺移除 atlas 项 |

性能测量的既有范围和口径见 [Local DVH](docs/performance/rt006-local-dvh.md)、[Metal WW/WL PoC](docs/performance/rt010-metal-wwl.md)、[Metal DVH PoC](docs/performance/rt011-metal-dvh.md)。这些历史或合成结果不是 D/E、患者验收或完整性能基线。

### 2026-10-12 历史验证记录（macOS arm64，不覆盖后续变更）

下表保留当时实际命令输出与数字，**不是当前版本重新验证结果**；不覆盖后续 A—E 工程、当前原生菜单或双语视觉表现。未实测项保留“未验证”，不代表通过。

| 项目 | 状态 |
| --- | --- |
| core / UI / gRPC 测试 | 已通过：`cargo test --workspace` 为 78 passed / 0 failed / 3 ignored（core 21、desktop 54、grpc 3）。3 个 ignored 用例需本地患者数据，显式 `--ignored` 实跑后 core `test_multiple_rt_objects_selection` 与 grpc `test_select_rt_objects_grpc` 通过；core `test_load_<patient-id>_dose_grid` 因缺少 `<patient-data-dir>` 未运行 |
| 默认 GPUI CLI 与窗口启动 | 已通过（自动冒烟）：`--smoke-dir` 驱动真实窗口完成六阶段并 exit 0，覆盖启动、加载与退出。未验证：人工交互、`--folder` 指向真实数据的命令行导入 |
| 三视图 / DVH / 线框实际交互 | 已通过（自动冒烟，演示数据）：frames=3（三视图均有帧）、线框投影非空、DVH 计算出 2 条曲线、统计窗口打开并写出 `dvh_stats.csv`。渲染已用 `--features visual-test` 抓图人工核对：`stage-0` 为轴位/冠状位/矢状位三窗加 ROI 面板，`stage-1` 为线框视图加旋转滑块，`stage-3` 为 DVH 曲线加 DVH Statistics 子窗口（ROI 列表与 Volume/Min/Mean/Max/D98/D50/D2 表）。未验证：真实数据下的方位/剂量单位核对、相机手动操作、导出内容与原结果逐项比对 |
| Shell 语法、参数与安全退出 | 语法已通过：`bash -n` 对 `run-gui.sh`、`run-server.sh`、`run-legacy-gui.sh`、`scripts/make_app.sh` 全部通过。参数已实测：`run-legacy-gui.sh 50052`、`run-legacy-gui.sh a b` 均按用法拒绝并 exit 2。`trap` 清理已实测：`make_app.sh` 退出后 `dist/` 无中间目录残留。未验证：`run-legacy-gui.sh` 的子进程清理与端口占用拒绝路径；`shellcheck` 本机未安装，未做静态检查 |
| 图标资源复制与生成器静态检查 | 已通过：`python3 -m py_compile scripts/gen_icon.py` 通过，`assets/icon.png`、`assets/icon.ico` 存在。经 `make_app.sh` 实际打包验证：sips/iconutil 由 `assets/icon.png` 生成 `.icns`（464k）并装入 bundle，`Info.plist` 通过 `plutil -lint`，无 Python/.NET 随包 |
| release 二进制原生链接与最低系统 | 链接已通过：`cargo build --workspace --release --locked` 成功；`otool -L target/release/rtview-desktop`（20 项）与 `target/release/rtview-grpc` 的依赖全部位于 `/usr/lib/` 或 `/System/Library/`，无非系统项。最低系统：裸 `cargo build` 未设 `MACOSX_DEPLOYMENT_TARGET` 时记录 `LC_BUILD_VERSION minos 11.0`（SDK 27.0）；经 `make_app.sh` 构建（脚本先 export 12.0）记录 minos 12.0，与 `LSMinimumSystemVersion` 一致 |
| `.app` / DMG 实际构建与启动 | 构建已通过：`./scripts/make_app.sh` 成功，产出 `dist/RTView-GPUI.app`（内含 17M 二进制 + `RTView-Hybrid.icns`，`plutil -lint` OK）与 `dist/RTView-GPUI.dmg`（8.4M），打包当时 bundle 内二进制与 `target/release/rtview-desktop` 字节一致（脚本每次都重新构建并复制，之后用 `--features visual-test` 构建会改变 `target/` 中的该二进制，bundle 内副本不受影响）。启动已通过（冒烟）：直接运行 bundle 内二进制 `--smoke-dir` 六阶段全部通过、exit 0。未验证：双击启动、ad-hoc 签名路径、Gatekeeper/公证 |
| macOS 12 最低版本实机运行 | 未验证 |
| Windows / Linux | 未验证 |
| 医学准确性与性能指标 | 未验证；演示/单元测试不代表临床或性能验收 |
