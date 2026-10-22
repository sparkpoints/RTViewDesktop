# Rust + C# → GPUI：首版优化对比与后续建议

> 2026-10-22 归档状态（优先于下文旧目录与保留措辞）：主 workspace 现仅保留 `rust-core` / `rust-ui`，C#/Avalonia 客户端、解决方案、专用 gRPC adapter、协议及旧启动脚本已移入 `backup/`，不参与主程序构建、测试或打包。第 10–18 节仍作为 Rust + GPUI 技术规范；其中“保留 legacy”现指在 `backup/` 保留源码，不要求纳入主 workspace。历史事实、证据与未完成验收保持原义；本次源码归档不表示医学、数值、性能、平台及回退退役门禁已全部通过。归档范围和恢复限制见 [`backup/README.md`](backup/README.md)。

> 独立源码执行入口：[`TASKS.md`](TASKS.md) 的 v2 状态表。来源冻结见 [`docs/source/README.md`](docs/source/README.md)。第 1–9 节保留历史事实，第 10–18 节是当前规范；建议不代表已完成，实际验证以任务记录为准。

> 用途：供本地进一步分析 GPUI 迁移的技术合理性、收益归因、功能对等与下一轮投入顺序。
> 撰写日期：2026-10-13。评估对象：当前 `gui` 分支工作区的 pre1 实现；原版基线：`ca2dc0f`（2026-09-29）。
> 本文是代码与工程分析，不是临床验证报告，也不是已经完成的性能验收报告。

## 1. 结论摘要

**结论：对于以本地、单用户、macOS 优先为目标的 DICOM-RT 研究桌面，迁移到 GPUI 有条件合理；已经能证明架构简化和部分重复计算减少，尚不能证明整体性能、医学准确性或跨平台体验优于原 Rust + C#。**

可以确认的主要收益：

1. 默认桌面从 Rust 后端 + C# UI 两个应用进程，变为 Rust 桌面直接调用 Rust 核心；不再经过本地 gRPC/Protobuf，也不再携带 .NET UI 运行环境。
2. 核心从服务实现中抽离成库，GPUI 与过渡 gRPC adapter 复用相同领域 API；医学计算不再依附 RPC 生命周期。
3. `Arc` 会话快照、大数组共享和 RT 对象切换复用，减少复制、目录扫描与 CT 重解码。
4. 多级等剂量线只重采样一次剂量平面；DVH 最大剂量范围从每 ROI 扫描一次，改为每次请求扫描一次。
5. 首版已具备有预算的 LRU 缓存、固定 CPU 工作线程、同类请求合并、协作取消和过期结果隔离，并非仍需从零补这些机制。
6. ROI 身份从名称提升为结构对象 UID + ROI 编号；统计和 CSV 进入共享核心，测试边界更清楚。

不能混为迁移成果的内容：

- 原版已有异步请求、部分缓存、DVH 取消/版本淘汰、三视图、等剂量线、线框相机交互、统计子窗口与 CSV 导出。
- DVH 三线性采样、边界样本排除、主要轮廓投影与 marching-squares 算法基本继承原版，不是 GPUI 带来的精度升级。
- 新旧三维均以闭合 RTSTRUCT 轮廓线框为主，不是三角表面重建或医学体渲染。
- 移除 gRPC 是“选择进程内架构”的收益；共享核心和算法优化也可服务其他 UI，不是 GPUI 独有能力。

**下一阶段优先顺序：医学/对象/导出语义与真实数据回归 → 交互和内存基准 → 根据测量优化热点 → 再考虑高级三维、依赖后端切换或全面退役旧版。**

## 2. 比较范围与证据口径

### 2.1 基线

- **原版**：`ca2dc0f` 中的 `rust-core` 服务、Avalonia/.NET 9 C# UI、原 gRPC 协议与打包脚本。
- **首版迁移**：当前工作区的 `rust-core` library、`rust-ui` GPUI 桌面、`rust-grpc` adapter、根 Cargo workspace 与新脚本。
- 当前迁移包含大量尚未提交的新文件，不能将 `HEAD` 当作 GPUI 版本。正式对比前应冻结新旧提交及构建清单。
- 以 `.codegraph/codegraph.db` 为了解项目的起点，再核对源码、旧版本内容、测试与现有发行物。索引用于定位，不代替源码和运行证据。

### 2.2 状态标记

| 标记 | 含义 |
| --- | --- |
| 已落地 | 有当前代码证据，能确认结构或行为存在；不等于性能已测量 |
| 原版已有 / 行为继承 | 不能归功于 GPUI 迁移的新收益 |
| 待实测 | 源码可推导方向，但没有可比负载与测量数据 |
| 后续建议 | 尚未实施；本文没有修改业务代码 |

本文路径均相对于仓库根目录。标有“旧”的行号指 `ca2dc0f` 中的文件；查看方式如 `git show ca2dc0f:rust-core/src/server.rs`。其余行号指撰写时工作区，后续修改可能改变行号。

## 3. 已落地优化对比清单

### 3.1 架构、部署与维护

| 项目 | 原 Rust + C# | GPUI 首版 | 收益与代价 | 状态 / 证据 |
| --- | --- | --- | --- | --- |
| 默认运行链路 | Avalonia UI → 本地 gRPC → Rust 服务 | GPUI → 进程内 Rust 核心 | 移除默认 RPC 调用、协议编解码、端口等待与后端生命周期管理；同时失去独立后端进程的故障隔离 | 已落地；`run-gui.sh:1-6`；旧 `run-gui.sh` |
| 核心依赖 | core 同时包含 Tonic、Tokio、Prost 与领域算法 | core 只保留 DICOM、ndarray、walkdir；协议依赖在 adapter | 领域计算可独立测试、复用和构建；仍需维护过渡 adapter | 已落地；`rust-core/Cargo.toml:6-9`、`rust-grpc/Cargo.toml:6-15`、`rust-core/src/lib.rs:1-22` |
| 开发工具链 | Rust + .NET + 两套依赖/构建体系 | 默认桌面统一 Cargo；旧版对照才需要 .NET | 减少默认开发与发行链路复杂度；增加 GPUI/Kit API、资源与原生工具链学习成本 | 已落地；根 `Cargo.toml:1-10`、`rust-ui/Cargo.toml:10-17`、`build.md:5-11` |
| 协议代码生成 | 原 core 构建需要生成协议 | core 无协议构建脚本；adapter 使用 vendored protoc | 普通核心/UI 开发不再依赖协议生成；协议仍需维护 | 已落地；`rust-grpc/build.rs:1-5` |
| macOS bundle | launcher + Rust 服务 + C# 程序 + 原生库 | 直接 Rust 桌面二进制 + 图标 | 减少随包运行环境和多进程启动；正式签名、公证、最低版本实机仍未完成 | 已落地；`scripts/make_app.sh:113-143`；旧同名脚本 |
| 打包可靠性 | 原脚本删除/覆盖旧输出，launcher 按端口可达判断服务 | 拒绝覆盖，独立 GPUI 输出名，核查 dylib 与 Mach-O 最低版本 | 避免误覆盖、未携带依赖和兼容性误声明；更严格检查可能阻止未来新依赖打包，需明确处理 | 已落地；`scripts/make_app.sh:43-55,63-98,146-153` |
| 旧版回退 | 原链路就是默认链路 | C# 与 gRPC 保留，仅由 legacy 入口启动 | 支持迁移对照与回退；维护成本暂时是两套 UI，不是已经完全统一 | 已落地；`run-legacy-gui.sh:1-19,49-82` |
| 可重复构建 | 原子项目各自配置 | 根锁文件 + `--locked`，Kit 固定 `=0.7.3` | 降低无意依赖漂移；pre 系列传递依赖仍需升级回归 | 已落地；`rust-ui/Cargo.toml:12`、`.gitignore:16-21`、`README.md:48-54` |

**归因提醒：**“统一 Rust 工具链、无需 .NET UI”与纯 Rust UI 选择直接相关；“不走 gRPC”由进程内调用实现；“领域库解耦”不依赖选用 GPUI。

### 3.2 数据、计算与响应性

| 项目 | 原版行为 | 当前改进 | 能确认什么 / 尚不能确认什么 | 证据 |
| --- | --- | --- | --- | --- |
| 大数组与会话快照 | 旧 DVH 请求复制剂量网格；RT 切换重新加载 | `Arc` 共享 CT/剂量与会话快照；RT 切换复用 CT 与已发现对象 | 能确认移除部分深复制和重解码；峰值 RSS 仍需实测，旧任务持有快照可能延长旧数据存活 | `rust-core/src/session.rs:21-66`、`rust-core/src/dicom_parser.rs:318-358,499-510`；旧 `rust-core/src/server.rs:157-158,515-516` |
| 多级等剂量线 | 每个百分比阈值重复剂量平面重采样 | 每请求重采样一次，再逐阈值运行 marching-squares | 消除与阈值数相关的重复采样；每一级的等值线计算仍存在，不能承诺某个提速倍数 | `rust-core/src/slice.rs:272-318`；旧 `rust-core/src/server.rs:395-440` |
| DVH 最大剂量扫描 | 每 ROI 扫一次完整剂量网格 | 每请求扫一次，所有 ROI 共享范围 | 减少重复范围扫描；每 ROI 仍使用全 CT 掩膜及遍历，不是稀疏/包围盒 DVH | `rust-core/src/dvh_calculator.rs:53-66,125-130,231-262`；旧同名文件 `82-88,153-171` |
| CPU 任务调度 | C# 已异步 RPC；旧 Rust CPU 工作混在 async 路径 | GPUI 有 3 worker / 7 lane；adapter 的 CPU 工作使用 `spawn_blocking` | 线程及同类请求排队更可控；不能称为“首次异步”或“所有计算已并行提速” | `rust-ui/src/app.rs:319`、`rust-ui/src/tasks.rs:68-85,157-188`、`rust-grpc/src/server.rs:153-187,336-363` |
| 快速重复操作 | 原版已有部分请求版本检查/取消 | 同 lane pending 请求 latest-only 替换，generation + revision 拒绝旧结果，协作取消 | 过期结果隔离与浪费控制已落地；取消不是任意时刻即时中断，需测时延 | `rust-ui/src/tasks.rs:193-210`、`rust-ui/src/app_tests.rs`；旧 C# `MainWindow.axaml.cs:631-678` |
| 切片/几何缓存 | 旧版有 mesh、DVH 曲线缓存与 WriteableBitmap 复用，但不是同等完整缓存 | 图像 128 MiB + 几何 64 MiB 名义负载预算 LRU | 有上限与复用策略；192 MiB 不等于进程 RSS 上限，也不是全部 CPU/GPU 资源预算 | `rust-ui/src/app.rs:76-85`、`rust-ui/src/cache.rs:32-64` |
| 热窗宽/窗位交互 | 旧请求可能重复处理覆盖层 | 几何命中后仅计算灰度；空 dose levels 跳过剂量平面采样 | 不应再将“每次热窗位重复算全部等剂量线”列为待修复问题；冷缓存、阈值变化仍有成本 | `rust-ui/src/app.rs:605-614`、`rust-core/src/slice.rs:250` |
| ROI 标识 | 旧协议/UI 大量使用名称匹配 | 领域层使用 `(struct_uid, number)` | 减少同名 ROI 歧义；保留旧协议的 adapter 仍按名称匹配，收益没有自动覆盖 legacy 客户端 | `rust-core/src/lib.rs:26-30,60-72`、`rust-grpc/src/server.rs:112-121,307-311` |
| 统计与 CSV | C# 实现分箱统计与 CSV | 核心复用相同统计语义，固定小数点输出 | 减少 UI/导出算法分叉，改善 locale 一致性；不是新增精确原始体素统计 | `rust-core/src/dvh_stats.rs:18-91`、`rust-core/src/export.rs:3-23`；旧 C# `MainWindow.axaml.cs:693-795` |
| 测试边界 | 原服务/UI 耦合较强 | 领域、合成 DICOM、UI 辅助逻辑和 adapter 分层测试 | 容易验证几何、身份、取消及接口一致性；“新 core = 新 adapter”不证明“新结果 = 原版 = 临床参考” | `rust-core/tests/regression.rs`、`rust-core/tests/dicom_fixture.rs`、`rust-ui/src/app_tests.rs`、`rust-grpc/src/server_tests.rs` |

## 4. 功能对等与未升级的边界

| 能力 | 判断 | 分析注意点 |
| --- | --- | --- |
| 轴位/冠状位/矢状位、窗宽/窗位、ROI 二维轮廓 | 首版已实现，属于迁移保留 | 合成坐标测试与 demo 不覆盖所有真实 DICOM 方位；三视图不是体渲染 |
| RTSTRUCT/RTPLAN/RTDOSE 选择及“不加载剂量” | 核心/适配层已保留，新增会话复用与事务式提交 | 仍需实测多对象引用链、失败/取消后的 UI 状态；不能仅看名称判断对象属于同一研究 |
| ROI / 等剂量级批量显隐、颜色 | 首版已实现，原版已有批量开关 | 新版显隐/颜色主要影响绘制；不要将这些现有控件再次列作迁移后待补功能 |
| 等剂量线与数值单位 | 已实现，采样重复工作减少 | UI 已标注按 grid max 归一化；显示仍采用最近邻采样，不得将该参考默认为处方剂量 |
| DVH、统计、CSV | 已实现，统计移入核心 | 已有累计/微分、Gy/%、cm³/%、tracker 与 legend；原版亦有这些主要能力。volume 是有效采样体积，统计继承分箱/插值语义 |
| 三维线框与相机 | 已实现，原版也已有 | 当前为 CPU 投影三维顶点后，用 GPUI 二维路径绘制；不是 GPU DVH、三角网格表面或体绘制 |
| gRPC 协议 | adapter 保留原 6 个 RPC，proto 未改 | 默认桌面不用它，不代表协议能力删除；没有因此新增统计/导出 RPC |
| Windows/Linux、无障碍、正式发布体验 | 未完成本轮验收 | “框架跨平台”不能替代目标平台构建、输入、字体、GPU、对话框与打包验证 |

### 4.1 应优先保留的医学语义警戒线

1. **完整八邻域限制是旧行为。** DVH 三线性采样在邻域不完整时丢弃样本，剂量网格最后一层/行/列和覆盖外区域可能影响有效体积。应显示或导出覆盖信息，而不是只给一个看似完整的 ROI Volume。证据：`rust-core/src/dvh_calculator.rs:177-257`、`README.md:58-61`。
2. **剂量几何限制未被迁移解决。** 当前仍以 `GridFrameOffsetVector` 前两个值的绝对差作为统一 dz，未完整表达首 offset、逐帧非均匀 offset 和递减方向。特殊网格不能因为切片“看起来合理”就判定已正确配准。证据：`rust-core/src/dicom_parser.rs:886-919,1048-1055`；旧同名文件 `754-788`。
3. **等剂量线算法不是新算法。** marching-squares 继承主要 case 连接与插值方式；新增边界保护与取消，不等于鞍点消歧、孔洞拓扑或连续曲线重建已经验证。证据：`rust-core/src/marching_squares.rs:19-25,45-150,168-176`。
4. **三维 quality 不是表面精度。** 当前生成器闭合已有轮廓，quality 不构成重建精度控制。证据：`rust-core/src/mesh_generator.rs:18-44`、`rust-core/tests/regression.rs:355-363`。
5. **研究目录是会话快照。** RT 清单与 CT 来自首次加载；切换 RT 不重新扫描/解码 CT。应明确“刷新/重新导入”的语义，避免外部改动后将旧 CT 与新 RT 混用。证据：`rust-core/src/session.rs:32-54`、`rust-core/src/dicom_parser.rs:354-358,499-510`。
6. **RT 对象切换不是影像序列切换。** 原、新版接口均没有 CT/MR series UID 选择；当前扫描路径汇集识别的 CT/MR 切片。应检测多影像序列并分组或拒绝混合，不能把复用 CT 描述为完整影像序列管理。证据：`proto/rtview.proto:97-102`、`rust-core/src/dicom_parser.rs:339-371,499-526`。
7. **像素比例不等于物理比例。** 三视图变换有意保留原版 Uniform 像素宽高比，没有 spacing 修正；各向异性/厚层 CT 的显示不能直接用于物理尺寸判断。证据：`rust-ui/src/view_math.rs:1-2,54`。若未来增加距离/面积测量，需先处理物理比例、方向与坐标映射。

这些多数是旧限制继承，不应写成“GPUI 引入的新回归”；但在推广新版前仍需处理或明确限制。

### 4.2 GPUI 的 GPU 加速实际覆盖什么

- CT 灰度展开为四字节像素发生在 CPU（`rust-ui/src/app.rs:623-630`），之后图片及路径交给 GPUI 绘制。
- 三维顶点的相机投影发生在 CPU worker（`rust-ui/src/app.rs:849-858`、`rust-ui/src/camera.rs:134-149`）；屏幕上的边段分桶/路径准备仍有 UI 工作（`rust-ui/src/app.rs:1454-1476`）。
- GPU 绘制加速不自动覆盖 DICOM 解析、剂量重采样、DVH、CPU 复制、统计排序和事件处理。
- 深度相关透明度/线宽不等于 depth buffer 遮挡；应称为“具有三维几何和相机交互的正交投影线框”，不贬为假三维，也不夸为完整 GPU 三维医学渲染。

## 5. 本轮验证与定量证据

### 5.1 本次实际执行

| 项目 | 结果 | 能证明 / 不能证明 |
| --- | --- | --- |
| `cargo test --workspace --locked` | **78 passed / 0 failed / 3 ignored**；core 21、desktop 54、grpc 3 | 证明本轮自动测试通过；3 个需本地患者数据的测试未运行，不能记为通过 |
| `bash -n run-gui.sh run-server.sh run-legacy-gui.sh scripts/make_app.sh` | 通过 | 仅证明 shell 语法；不证明运行、端口占用、清理和分发全部成功 |
| `git diff --check` | 通过（检查时现有差异） | 检查现有差异格式，不是业务验收 |
| Rust/Cargo 环境 | rustc 1.98.1、cargo 1.98.1；macOS 当前本机 | 不代表依赖 MSRV 或其他平台兼容性 |
| 依赖警告 | `block v0.1.6` 有 future-incompatibility 警告 | 当前测试仍成功；升级编译器前需要核查和回归，不应隐去警告 |

本轮**未重新启动 GUI、未重跑真实数据导入、未重新构建/签名/公证发行包、未测试 Windows/Linux，也未执行可比性能基准**。`RUN.md:77-92` 记录了此前的 demo 自动冒烟、截图和打包结果；该记录不是本轮重新验收，也不是医学准确性证据。

### 5.2 本地发行物体积快照

| 口径 | 本地旧包 | 本地 GPUI 包 | 快照差异 |
| --- | --- | --- | --- |
| DMG 文件逻辑字节大小 | `32,906,460` bytes，约 31.38 MiB | `8,414,912` bytes，约 8.03 MiB | 约减少 74.4% |
| `.app` 磁盘占用，`du -sk` | `73,056` KiB，约 71.34 MiB | `17,516` KiB，约 17.11 MiB | 约减少 76.0% |

- 旧 DMG 修改时间：2026-09-29；新 DMG 修改时间：2026-10-12。没有足够构建来源清单把现有旧包严格绑定到本文基线提交。
- 这是现有文件的实际体积差异，支持“当前 GPUI 包更小”的观察；**不是同提交、同功能、同 profile、同工具链控制变量下的实验**。
- 原 core release 为 `opt-level="z" / lto=true / panic=abort`；新 workspace 为 `opt-level=3 / lto=thin` 等设置。若将两者运行差异全部归因于 GPUI，会混入编译配置与算法改动。
- 不从包大小推导启动速度、峰值 RSS、帧率或临床功能对等；这些必须分别测量。

## 6. 第一版之后的优化建议

优先级定义：**P0** 为扩大真实数据使用/发布前的正确性与误导风险；**P1** 为下一轮稳定性、可观测性与真实负载优化；**P2** 为测量证明必要后再做的能力/架构优化。P0 不代表全部都是迁移新增缺陷。

### 6.1 P0：先建立正确性与结果来源闭环

| 编号 | 建议 | 实施方向 | 验收标准 |
| --- | --- | --- | --- |
| P0-01 | 给剂量网格几何建立支持矩阵 | 检查 frame offset、方向、间距及引用关系；不支持的情况明确警告/拒绝分析，不静默按统一 dz 处理；随后再决定逐帧映射实现 | 覆盖正常网格、首 offset 非零、递减、非均匀 offset、各向异性/旋转；与已知坐标参考逐项比较 |
| P0-02 | 显示剂量参考与 DVH 有效覆盖 | 区分“相对剂量网格最大值”与“处方归一化”；区分完整 ROI 体积与有效剂量采样体积，提供丢弃样本/覆盖说明 | 无剂量、不完整覆盖、热点大于 100% 等情形不会产生无来源的百分比或完整体积假象 |
| P0-03 | 导出必须能追溯冻结快照 | 保存 ROI 身份、study/session generation、RT 对象来源、bin step、单位与覆盖语义；尽量保留现有九列 CSV，额外来源放附属清单或明确版本化格式 | 导出对话框打开后切换 study/ROI，再保存时，用户明确知道导出的是点击时快照还是当前结果；统计窗与文件的来源可解释 |
| P0-04 | 冻结医学回归基线 | 使用合法匿名数据，同时保留原版输出、当前输出与独立参考；覆盖同名 ROI、多 RT 对象、无剂量、异常输入、边界采样 | 明确数值容差、允许差异及原因；不能仅以“新 core 与新 adapter 相同”作为正确性结论 |
| P0-05 | 区分请求切片与正在显示的切片 | 当前更新 voxel/index 后仍保留旧 frame 到新结果到达；为 frame 携带 generation/index，分开 requested/displayed 状态，明确“更新中”；同时验收失败/取消画面 | 人为延迟 worker 200 ms 后连续翻片/拖动，不能让新 index 标签与旧图像形成无提示的医学对应；对过渡态读数/截图给限制 |
| P0-06 | 检测并隔离多 CT/MR 序列 | 按影像序列 UID/几何分组，至少先对混合序列明确告警/拒绝；是否提供完整序列选择器另行定义 | 同文件夹含不同 series、CT/MR 或不同几何时，不静默组成一个可分析体积 |

导出说明：统计窗和 CSV 已复用 `statistics`，同一时刻的 ROI 集合与基础单位能够对齐；但导出会冻结点击时的曲线，而统计窗跟随当前 owner 状态。应补**来源提示与快照标识**，不是重复实现统计算法。证据：`rust-ui/src/app.rs:923-947,2160-2169`。首版也已对部分 DVH 结果禁用导出，不能将“禁止导出未完成计算”重复列为待做。

显示帧说明：generation/revision 防止旧结果覆盖新结果，**不自动保证等待期间图像和最新 index 标签一致**。`rust-ui/src/app.rs:1127-1129,1276-1279` 先更新请求位置；`1195-1198,1229,1293-1321` 使用保留的 frame 与最新 voxel 组织视图。这是需要明示的过渡态，而不是说已经发生了永久错片。本轮未在真实窗口重现，验收需故障/延迟注入。

### 6.2 P1：把真实负载与失败路径做成可测量系统

| 编号 | 当前依据 / 问题边界 | 建议 | 验收标准 |
| --- | --- | --- | --- |
| P1-01 | CPU 缓存释放尚未与 GPUI 图片 atlas 释放闭环 | 为图片淘汰/研究切换建立退休队列，UI 安全阶段释放不再使用的图片；维护活跃 frame 与窗口引用 | 连续冷翻片/窗位变化 1,000 次及切换研究 10 次，记录 atlas/GPU/RSS 是否进入稳定区间；不以 CPU LRU 替代 GPU 验收 |
| P1-02 | worker panic 被捕获，但未转为业务失败终态；多处 submit/paint 错误未处理 | 保留 worker 防崩机制，同时发 Failed(ticket)，处理提交拒绝，清 busy，给可重试提示；绘制失败去重记录 | 注入 panic、池关闭与上传失败，后续任务仍可运行，loading/DVH busy 不悬挂，错误不携带患者隐私 |
| P1-03 | 保存操作沿用 latest-only lane，pending 导出可被后续保存替换 | 导出改为独立有界 FIFO，或单次 busy 明确拒绝重复操作；写临时文件再原子替换，确认覆盖，绑定导出来源 | worker 忙时连续保存 A/B，必须两份完成或明确拒绝其一，不能静默少一份；满盘失败保留原文件 |
| P1-04 | DVH 鼠标事件/重绘复制并排序曲线，统计窗随 owner notify 重算 | 按 curve revision + 显示设置缓存派生曲线/bounds/统计；保留现有二分 tracker，仅复用准备好的 series；按变更生成绘制 batch | 大 ROI/细 step 下，分别测统计窗开/关时 move/paint 的 p95 与分配量；不改变底层累计曲线统计语义 |
| P1-05 | 已有 lane 池、合并与取消，但没有完整端到端基准 | 记录 request→enqueue→start→compute→UI commit→present；区分排队、计算、主线程和 GPU 提交，并计合并/取消/丢弃数 | 同数据、同轨迹重复运行，提供冷/热 p50/p95 与取消时延，不只报平均计算耗时 |
| P1-06 | 名义 LRU 预算不是全进程内存预算，共享 geometry 也影响计费 | 联合记录 CT/剂量 Arc、在途任务快照、缓存实际容量、活跃帧、mesh/投影、DVH 与纹理资源；测切换峰值 | 反复切换大研究、相机和 ROI，内存回落可解释；不能用“192 MiB 缓存”宣称 RSS 有上限 |
| P1-07 | DVH 上限虽存在，但可接受的最大 bin 数仍很大 | 将 bin 数、ROI 数、体素数和预计结果字节纳入资源预算；按需限制请求，给明确错误/进度；保持默认行为与回归一致 | 上限附近不会无提示产生巨量分配/长时阻塞；常规参数保持兼容；取消可释放在途工作 |
| P1-08 | DVH 仍每 ROI 分配全 CT mask、遍历全 CT | 先 profile，再考虑局部包围盒、稀疏索引或跨请求掩膜缓存；缓存必须纳入 ROI 身份、几何及算法版本 | 与现有采样/体积结果在约定容差内一致，正确覆盖多轮廓/孔洞/重叠情形；报告时间与峰值内存变化 |
| P1-09 | 切片取消是协作检查，不是即时中断 | 测大图窗位转换、单个超大轮廓及整个导入的取消延迟；必要时对连续工作分块检查 | 在真实大样本下达到约定取消预算，同时避免过密原子检查引入明显退化 |
| P1-10 | 会话缓存冻结首次 CT/对象清单 | 提供明确“重新导入/刷新”入口，记录会话来源及时间；刷新也使用事务提交 | 外部文件新增/删除/变更后，用户可显式更新；失败不留下旧 CT + 新 RT 的来源混淆 |
| P1-11 | CSV 转义保留旧行为，不等于电子表格公式安全 | 在不破坏原始 ROI 名称追溯的前提下，制定电子表格安全导出策略；检查 ROI 名称是否携带敏感信息 | 覆盖公式前缀、逗号、引号、换行、Unicode 和 locale；实际电子表格导入行为可复现 |
| P1-12 | Kit/pre 依赖及目标平台尚需约束 | 锁定依赖与构建来源，记录升级清单；增加最低 macOS 实机、资源/字体/对话框与异常启动测试 | 每次升级均有 core/UI/adapter + 原生链接 + demo 冒烟；正式发布前完成签名/公证与下载启动验收 |

上述首版具体问题的证据与边界：

- **GPU 图片生命周期（P1-01）**：`rust-ui/src/app.rs:630` 创建新 `RenderImage`，`1314-1321` 直接 `paint_image`；`rust-ui/src/cache.rs:53-69` 淘汰/clear 仅释放缓存值，当前 UI 未调用图片卸载。实际锁定 `gpui-pre 0.3.9` 的 `src/window.rs:5072-5087` 按 image ID 加入 sprite atlas，`5174-5185` 提供显式 `drop_image`；其 `src/elements/image_cache.rs:195-196,237-240` 要求从窗口移除不再需要的图片。因此应核查并闭合 CPU 淘汰与 GPU residency，而不是宣称已经实测了 GPU 泄漏。依赖源码位于本机 Cargo registry，可在同版本源码中复核；后续升级需重新检查契约。
- **失败终态（P1-02）**：`rust-ui/src/tasks.rs:178` 丢弃 `catch_unwind` 结果；`rust-ui/src/app.rs:388,400,602,778,849,956` 等未使用 `submit` 返回值，`1314` 忽略绘图结果。现有“panic 后下一任务仍执行”的测试只证明调度恢复，不证明当前业务 busy 自动结束。
- **保存不能静默合并（P1-03）**：`rust-ui/src/app.rs:955-961` 使用 lane 6 保存；`rust-ui/src/tasks.rs:74` 替换同 lane pending 闭包。只有第一份尚未执行且新请求到来时才发生替代，不是每次重复保存必然丢失；这是应进行受控注入验证的副作用调度问题。
- **主线程重复准备（P1-04）**：`rust-ui/src/app.rs:1097-1115` 建立曲线副本，`1498,1520-1528` 在绘制/鼠标事件使用；`rust-ui/src/plot.rs:16-22` 再过滤排序。统计窗口 `rust-ui/src/app.rs:2148-2169` 随 owner 更新重算，核心 `rust-core/src/dvh_stats.rs:32-33` 克隆排序。当前 tracker 已二分查邻点，优化重点是避免反复准备，不是另写一个 tracker。

资源预算补充：`rust-core/src/dvh_calculator.rs:60-66` 已拒绝超过 10,000,000 个区间的请求，并非毫无限制；但合法上限附近单 ROI 的 bins 约 40 MB、输出 samples 约 80 MB，还未包含全 CT mask、统计复制和其他在途数据。该估算是分配规模分析，不是实测 RSS；默认 GUI 请求不一定达到该上限。

### 6.3 P2：有测量依据再做的增强

1. **进一步拆分剂量平面与等值线缓存。** 现有几何命中已经避免热窗位重算剂量；逐级显隐/颜色也已主要影响绘制，不需要重算。若阈值数值编辑成为热点，可单独缓存重采样平面，再按 level 集合生成线段。先估算 plane 占用与收益，不重复叠加无预算缓存。
2. **渐进首帧与按需计算。** `rust-ui/src/app.rs:166-197` 的 loaded 流程先生成全部 ROI 线框，再提交加载结果；若 mesh 占首帧耗时明显，可拆为影像先就绪、线框懒加载/渐进加载。DVH 新增可见 ROI 时，也可在 profile 支持下仅计算缺少的 `(data, ROI, step)` 结果，不能忘记 step/代际失效。大线框再按测量决定 LOD、分块取消或拾取索引，而不是盲目增加 worker。
3. **逐步拆分主 UI 文件。** 当前 `rust-ui/src/app.rs` 约 2,254 行，旧 C# 主窗代码约 1,883 行；迁移没有自然带来代码量下降。按 study 状态、三视图、线框、DVH、统计/导出边界拆分，避免一次性重写。
4. **补齐平台体验。** 建立快捷键、键盘焦点、屏幕阅读器/无障碍、HiDPI、字体和文件对话框矩阵；ScottPlot → 自绘图的取舍应按实际分析操作而不是截图美观评价。
5. **高级三维单独立项。** 若需要真实表面/体渲染，另行定义三角重建、GPU 资源和医学验证要求；不要把轮廓闭合或 GPUI canvas 当成该能力已经完成。
6. **不要先切换 GPUI Fast 或升依赖来“提速”。** 当前固定 `gpui-kit=0.7.3`、upstream 默认后端。只有 profile 显示具体后端瓶颈且候选方案经过同数据测量，才值得更换。
7. **保留 adapter 直到对照退出条件满足。** 当前协议仍依赖 ROI 名称；若未来需要持续对外 API，可考虑兼容新增 typed ROI ID。若只做本地应用，则先明确 adapter 是验证工具还是长期产品能力。
8. **物理显示与隐私模式按用途补齐。** spacing-aware 三视图、方向/物理坐标/HU 读数与距离测量是不同能力，不能因有三视图就认为已具备。研究浏览可以逐步建设，但任何物理尺寸判断前须提升为正确性门槛。当前患者面板显示姓名/ID（`rust-ui/src/app.rs:1681`），可增加遮蔽模式用于截图/录制；CSV 不主动带患者字段也不等于 ROI 名称已匿名化。

## 7. 如何判断“选择 GPUI 本身”是否合理

### 7.1 不把架构与框架绑定

| 方案 | 主要优点 | 主要成本 | 适用条件 |
| --- | --- | --- | --- |
| 保留原 Rust + C# + gRPC，优化服务和协议 | UI 迁移成本小；保留 Avalonia/ScottPlot 与进程隔离 | 两套工具链、双进程、协议/复制与打包复杂度继续存在 | Windows/既有 UI 生态、独立服务或远程能力更重要 |
| Rust 核心 + C# 进程内 FFI | 可移除 IPC，同时保留原 UI 生态 | FFI ABI、所有权、异步回调、缓冲生命周期和异常边界需额外设计；并非零成本 | 主要问题在传输，UI 不需要重写 |
| 当前 Rust 核心 + GPUI | Rust 数据与所有权体系贯通，默认构建/部署统一；可自定义绘图 | GPUI/Kit 依赖与平台成熟度、自绘图交互、无障碍及单进程隔离成本 | 本地 Rust 桌面、macOS 优先、愿意维护自定义交互 |

**因此，纯粹发现 gRPC 是瓶颈，并不足以单独证明必须改 GPUI；需要同时证明统一工具链、UI 定制与长期维护收益值得迁移成本。**

### 7.2 建议的继续/暂缓条件

继续 GPUI 路线的依据：

- 默认产品确实是本地单用户桌面，独立/远程后端不是近期必要能力。
- 医学回归与对象来源正确，核心稳定性可独立验证。
- 对照实验确认至少关键交互或工程维护有可接受的收益，没有显著退化。
- 目标平台、所需图表操作与无障碍能力有可完成的验收方案。

应暂缓彻底删除旧版或扩大发布的条件：

- 真实数据方位/剂量/体积差异无法解释。
- 只在 demo 上成功，仍无法稳定处理大研究、快速切换和异常文件。
- Windows/Linux 是硬要求但尚未验证，或 ScottPlot/原 UI 的必要交互没有补齐。
- 为追求帧率不断切换依赖，缺少受控基准与可回退构建。

## 8. 下一轮对比实验清单

### 8.1 隔离收益来源

建议至少区分三种链路：

1. **A：原 `ca2dc0f` Rust 服务 + 原 C# UI。** 测完整旧产品行为。
2. **B：当前 `rust-grpc` adapter + 原 C# UI。** 尽量隔离共享核心重构/算法改动的效果；不等于原服务基线。
3. **C：当前 GPUI + 相同当前 core。** 在与 B 相同 core 下分析 UI/IPC/运行环境差异。

A→B 用于观察核心/adapter 改进；B→C 用于观察前端/IPC 改变。仍需记录 profile、工具链、依赖、功能设置与进程隔离差异，不能据此直接分离每一项因果。

### 8.2 测量矩阵

| 测量项 | 统一操作 / 负载 | 记录内容 |
| --- | --- | --- |
| 启动 | 直接运行已构建二进制/.app，不把首次 Cargo/.NET 编译混进去 | 进程启动到首个可交互窗口；冷/热分别重复测量 |
| 导入 | 同一批合法匿名研究：小/中/大 CT、多 RT 对象、无剂量和异常样本 | 扫描/解码/首帧时间、峰值 RSS、失败恢复与对象来源 |
| 三视图切片 | 固定滚动轨迹、窗位轨迹、相同 ROI 与等剂量 level 集合 | p50/p95 end-to-end 延迟、帧时间、请求合并、缓存命中率 |
| 多级等剂量线 | 1/6/更多级别，冷/热几何缓存分别测 | 重采样次数、等值线时间、主线程绘制成本、内存 |
| DVH | 相同 ROI、step、剂量覆盖与体素几何 | 首 ROI/全部 ROI 时延、有效体积、D98/D50/D2、峰值 RSS、取消时延 |
| 三维线框 | 相同顶点/边数量、显隐集合和相机轨迹 | 投影与路径准备时间、present 帧时间、选择/高亮正确性 |
| 统计与导出 | 相同曲线、单位和冻结来源；导出期间切换研究 | 内容逐项对照、locale、来源清单、文件写入错误与提示 |
| 压力/生命周期 | A→B→A 导入，连续切换 RT，快速触发/取消 DVH，开关统计窗 | 旧结果混入、任务积压、内存回落、关闭/退出行为 |
| 发布/平台 | 构建后直接 .app 启动，最低 macOS 与所需 Windows/Linux | 图标/着色器/字体/对话框、签名与下载启动、平台特有错误 |

`rust-core/examples/benchmark.rs` 可用于核心微基准，但它使用很小的确定性合成研究，只能判断局部实现变化，不能代替真实大小 CT、UI、RPC、GPU 或医学精度基准。

指标预算应在首次测量后确认。例如 60 Hz 下每帧约 16.7 ms 可以作为**候选渲染预算**，而不是声称当前已经达标；非渲染后台任务不应硬套同一预算。

## 9. 可执行的后续待办

### 已完成，可保留

- [x] 默认 GPUI 进程内调用共享核心，保留独立 legacy 入口。
- [x] core / UI / adapter 工作区分层与锁定依赖。
- [x] Arc 大数组/会话共享、RT 切换 CT 复用。
- [x] 多级等剂量线平面重采样复用、DVH 范围扫描复用。
- [x] lane CPU 池、pending 合并、版本隔离与协作取消。
- [x] 图像/几何预算 LRU；热窗位不重算命中几何。
- [x] typed ROI 身份、共享统计与 CSV、自动测试。

### 下一轮分析/实施

- [ ] 冻结 A/B/C 版本与构建来源，归档当前新旧输出。
- [ ] 制定匿名数据回归集和允许数值差异，不使用 demo 替代。
- [ ] 核查剂量网格几何支持与有效 DVH 覆盖提示。
- [ ] 明确 study/RT/导出快照来源，验收失败/取消/切换期间画面。
- [ ] 闭合 CPU 图片淘汰与 GPU atlas 卸载，验收真实长时间使用内存。
- [ ] 补 worker panic/提交拒绝/绘图失败终态；导出不再静默合并副作用。
- [ ] 增加端到端延迟、缓存和 CPU/GPU/在途数据内存记录。
- [ ] 优先减少 DVH/统计主线程重复准备，再按真实 profile 决定稀疏化、懒 mesh 与剂量 plane 缓存。
- [ ] 核查自绘 DVH 交互、平台输入与无障碍对等。
- [ ] 完成最低系统实机与实际目标平台验收，再讨论退役旧 UI。

**最终判断标准不是“改成了纯 Rust”或“用了 GPU UI”，而是：医学语义不被模糊、真实交互更稳定、部署维护更可控，且可测量收益足以覆盖迁移和长期维护成本。**

---

# 第二部分：DICOM-RTS 综合优化提升执行计划（v2）

> 编制日期：2026-10-13。适用范围：当前 `gui` 工作区的 Rust 核心 + GPUI 客户端，以及保留的 `rust-grpc` / C# legacy 对照链路。
>
> **文档性质：待执行方案，并非已经完成的代码修改或性能实测。** 本部分建立在上文 pre1 代码审查和本轮围绕数据流、GPU 计算、GUI 工作区的架构讨论上；新增类型和目录为提案，需要在仓库内复核后落地。
>
> **阅读优先级：** 上文第 1–9 节为截至 pre1 的已知事实、缺陷与原有待办；本部分是下一轮推荐实施顺序。若优先级表述有差异，以本部分“正确性门禁优先、先测量再加速”为执行顺序，但不改变既有事实判断。

## 10. 目标、范围与非目标

### 10.1 项目目标

把当前 GPUI 首版升级为**以物理空间为基准、CPU/GPU 数据流统一、任务型多视图可复用**的 DICOM-RT 研究与计划复核桌面：

1. **正确性：** CT/MR series、RTSTRUCT（RS）、RTPLAN（RP）、RTDOSE（RD）的身份、引用、几何、单位和覆盖范围可追溯；当前画面、统计、导出绑定同一来源快照。
2. **数据流：** 文件只在必要时扫描和解码；原始数据由 CPU 领域层集中持有，`Arc` 引用共享；GPU 资源按需驻留，不由 Tab/窗位变化引发无意义上传。
3. **响应性：** 交互请求有版本、取消、异常终态与可观测时延；滚片、窗位、ROI 显隐尽量只变更视图参数。
4. **计算：** 先优化 ROI 局部遍历与 CPU histogram；只有经基准证明获益后才引入 GPU DVH；始终保留独立 CPU 参考实现。
5. **GUI：** 以 Overview 为默认入口，Structures、Dose & DVH、3D、Data 为任务型工作区；中央 Viewer 优先，左右面板可折叠，空间坐标与对象选择可联动。
6. **工程交付：** 每阶段可构建、可测试、可回退；保留 A/B/C 对照与原 legacy 链路直到退出条件满足。

### 10.2 非目标及防止范围膨胀

- 本轮不宣称临床 TPS、临床级剂量引擎或可用于放疗计划批准；不新增计划优化、剂量重计算或治疗机控制能力。
- 不一开始替换全部 GPUI 图像绘制为自定义 Metal/wgpu 管线；先做独立显示 PoC 并验证 GPUI 资源接入接口。
- 不因为“GPU 更快”而删除 CPU reference、改变 DVH 分箱/边界语义、忽略不完整剂量覆盖。
- 不在基础工作区改造期同步做 ROI 三角表面重建/体渲染/完整跨平台后端迁移。
- 保留 `rust-grpc`/C# 为对照与回退，不在验收前删除。

## 11. 依赖关系与目标数据架构

### 11.1 总体数据流（逻辑层，不要求一次性拆 crate）

```text
DICOM files (CT / RS / RP / RD)
  -> metadata-only scan / UID and reference index
  -> series + frame-of-reference selection / geometry validation
  -> bounded decode, normalize representation (no redundant RGBA)
  -> StudyStore: immutable CT/RS/RP/RD objects [Arc]
  -> SessionSnapshot: selected typed identities + generation
       |-> CPU derived caches: contour index / sparse mask / dose plane / DVH
       |-> GPU residency: CT/dose texture / contour & geometry buffers
       |-> ComputeBackend: CPU reference -> optimized CPU -> optional GPU
       `-> GPUI WorkspaceState -> reusable Viewer / DVH / Inspector
```

**基本原则：** “一次解码”指相同已载入对象不因切 Tab、窗位或 RS/RP 切换而重复解码；不意味着文件扫描或像素永远必须全部一次性载入。CPU `Arc` 共享也不意味着 GPU 上传零拷贝。

### 11.2 数据对象与生命周期

| 数据 | 唯一权威内容（CPU） | 派生/设备资源 | 失效触发 | 禁止的无谓操作 |
|---|---|---|---|---|
| CT | series UID、SOP 切片/帧引用、原始或规范化整型像素、逐帧 rescale、真实 patient geometry | GPU CT texture/slab；显示 plane | 内容版本/series 或几何改变 | 每次滚片、窗位重新读盘/重传整卷 |
| RS | struct SOP UID、ROI number、原始 patient-space contours、引用关系 | 分层轮廓索引、ROI 局部 mask、3D line buffer | RS/ROI 或算法版本变化 | 为所有 ROI 预先生成整个 CT 尺寸 mask |
| RP | plan SOP UID、beam/control-point、处方与引用链 | 可选 BEV/束流几何 | 切换 RP、plan 内容修订 | 为纯元数据 RP 分配 GPU 体积 |
| RD | dose SOP UID、原始整数/支持的数据格式、DoseGridScaling、单位/类型、逐帧空间几何 | GPU dose texture / sampling buffers、剂量平面、DVH | RD 修订、配准/采样规则改变 | 导入时无依据地将 RD 永久重采样成 CT 网格 |
| 会话 | CT/RS/RP/RD 的 `Arc` 引用、UID 与 generation | UI selection、ticket、显示状态 | 选择不同数据组合 | 切换 RT 时深复制 CT/RD |

注意：DICOM 表示并不保证所有 CT 像素都能无条件放进 `i16`，所有 RD 都是 `u32`；依据 Pixel Representation、Bits Allocated、Transfer Syntax 等做受检验的规范化。规则体积可用 affine，非均匀 frame 位置应使用逐帧映射；不同 Frame of Reference 不得静默假定对齐。

### 11.3 建议接口草图（非直接编译补丁）

```rust
struct StudyStore {
    ct_series: HashMap<SeriesUid, Arc<CtVolume>>,
    structures: HashMap<SopUid, Arc<StructureSet>>,
    plans: HashMap<SopUid, Arc<Plan>>,
    doses: HashMap<SopUid, Arc<DoseVolume>>,
}
struct SessionSnapshot {
    generation: u64,             // 仅用于新旧请求与结果提交隔离
    ct: Arc<CtVolume>,
    rs: Option<Arc<StructureSet>>,
    rp: Option<Arc<Plan>>,
    rd: Option<Arc<DoseVolume>>,
}
struct ComputationKey {
    source_ids: SourceIdentities, // UID + content revision
    geometry_revision: u64,
    algorithm_revision: u32,
    params: CanonicalParameters,
}
```

**两种版本必须区分：** (a) 缓存按 source identity + content/geometry/algorithm revision + 参数进行复用；(b) UI 结果按 session generation + request ticket 判断是否可以提交。不能用当前 session generation 作为一切缓存的唯一 key，否则 A→B→A 反复切换会造成不必要失效。

### 11.4 三条实际请求链路

- **加载 CT/RS/RP/RD：** metadata scan → series/reference 校验 → 有界解码 → 不可变 StudyStore 对象 → 构造新 Snapshot → 事务式 UI commit → 首帧优先 → dose/ROI/3D 渐进生成。失败保留旧完整会话，不拼接旧 CT 与新 RD。
- **滚片/窗位：** 仅更新 requested patient-space plane / WW-WL → 查 GPU CT/RD residency 或 CPU 缓存 → 新帧显示；RS 使用分层轮廓索引；不得触发 DVH 或重新导入。必须区分 requested frame 和 displayed frame（上文 P0-05）。
- **计算 DVH：** Snapshot 引用 + ROI identity + dose identity + geometry/sampling versions → ROI 局部掩膜/稀疏索引 → CPU optimized 或 GPU 后端 → bins、有效覆盖、统计及来源信息 → immutable result → DVH view / CSV 共享；延迟结果仅按 ticket 许可显示。

### 11.5 缓存、内存和 GPU 资源

- **不可变数据区：** CT、RD 体素及 RS/RP 领域对象由 `Arc` 共享，基于数据源显式释放；长期驻留对象要纳入 RSS 预算。
- **CPU 派生预算：** 单独记录 slice image、geometry、sparse mask、DVH、统计曲线及 worker in-flight 的真实容量，避免把名义 192 MiB LRU 视作总内存上限。
- **GPU residency 预算：** 以 device、object UID、source revision、texture format/representation 为 key；不包含窗位、ROI 显隐或 slice index。按设备纹理上限与预算选择 full 3D、slab/brick 或 2D fallback。三正交视图需要考虑跨整个 z 方向的数据访问。
- **安全退休：** UI/CPU 缓存淘汰、GPU command buffer 使用结束、GPUI atlas/unload 之间建立可验证的释放流程；无证据前不宣称现有资源必然泄漏。
- **GPU 回读：** 优先让显示值在 GPU 内部完成合成；DVH 只回读 histogram/小型统计，不回传全部逐体素剂量。

## 12. 计算与显示：CPU 优先、GPU 受控扩展

### 12.1 先做性能画像，再进行优化

每个阶段记录 `request→enqueue→start→compute→commit→present` 的 p50/p95，以及在途任务、分配、缓存命中率、CPU/RSS 与 GPU residency。固定匿名研究数据集，复现滚片/窗位、RT 切换、ROI 显隐、大 ROI DVH、3D 旋转、导出。保持基线 A 旧 Rust+C#、B 新 core+gRPC+C#、C GPUI+同新 core（上文第 8 节）；GPU PoC 应再和 C 的 CPU 渲染/计算路径进行同 core 对照。

### 12.2 CPU 计算优化的第一批目标

1. **ROI 局部化：** 在 `dvh_calculator.rs` 仅遍历 ROI 可信 bounding region；按切片构建局部 mask 或 sparse index；保留现有 contour 填充、孔洞、边界、体素体积与 8 邻域采样排除语义。用全 CT reference 逐点/逐 bin 对照，不擅自更改 volume 定义。
2. **Rayon/有界并行：** 只有在单线程局部化之后 profile 仍显示 CPU hotspot 才尝试 per-slice/per-ROI chunk、线程局部 histogram 与确定性归并；避免与已有固定 worker 池互相超额订阅 CPU。
3. **请求结果准备缓存：** `app.rs` 与 `plot.rs` 的曲线克隆/排序、统计窗重复计算改为 revision-aware 派生数据，维持原统计/曲线算法。
4. **按需首帧：** CT 可用后先显示初始图像；大规模 3D 线框与不可见 ROI 的几何后台渐进生成。

### 12.3 GPU 首选项目：CT / RD 显示 PoC

**原因：** 高频窗位、缩放、切片采样具有高度数据并行性；比立即重写医学定量算法风险更低。

- PoC-1：对单 Axial 视图上传原始/规范化 CT 像素纹理，以 shader 做 HU 与 WW/WL、LUT；窗位更新只改 uniform。与 CPU RGBA 路径比较图像/性能。
- PoC-2：按 patient coordinates 对 RTDOSE 做屏幕空间采样及颜色叠加，严格区分相对 grid max 与处方剂量归一化；正确处理不支持/非均匀 frame 位置并显示限制。
- PoC-3：扩展 coronal/sagittal；采用 spacing-aware MPR。与已知坐标基准对照而不仅是截图看起来相似。
- **集成门槛：** 当前锁定 `gpui-pre 0.3.9` 的底层 renderer/纹理所有权、Metal 外部 texture 互操作、生命周期与重新绘制接口需要源代码核查和单独实验。独立 Metal/wgpu compute 纹理不能预设能够零拷贝直接交给 GPUI `paint_image`。若无法安全互操作，保留 CPU/GPUI fallback 或先用受控 GPU readback PoC 比较端到端收益。

### 12.4 GPU DVH：仅在 CPU 稀疏化之后立项

执行路径：ROI sparse indices/weights → GPU dose sample → workgroup-local or tiled histograms → reduction → cumulative curve → 小型统计回读。须测 GPU upload/compute/sync/readback 的总耗时；对 bins 数设置实际预算，处理 histogram atomic contention；保留 CPU Reference/CPU Optimized/GPU Accelerated 三模式。

医学一致性验收至少比较有效采样计数/体积、每 bin 差异、累计曲线、D98/D50/D2、Gy/% 显示、覆盖外区域以及 bin 边界；为数值误差预先设置**经专家确认的绝对/相对容差**，不可仅凭显示曲线一致判定合格。对浮点采样及并行归并引入的差异须记录来源。

### 12.5 三维显示只做渐进提升

先减少重复 CPU 投影与路径批处理；profile 证明线段量和相机旋转成为瓶颈后，再试 GPU vertex buffer / line rendering。真正的 ROI 三角面重建、体 ray casting 与遮挡逻辑作为独立后续项目，不能把现有闭合轮廓线框描述为三维表面。

## 13. GUI：任务工作区 + 子视图的实施规范

### 13.1 主导航与布局

**推荐 5 个工作区 Tab：**

| Tab | 中央默认视图 | 左侧上下文 | 右侧 Inspector（按需） | 主要业务 |
|---|---|---|---|---|
| Overview | 2×2：Axial / Coronal / Sagittal / 3D（可将第四视图换 DVH） | 当前 Study、对象组合与快捷显示 | 默认隐藏 | 打开后第一眼了解影像及 RT 数据状态 |
| Structures | 三视图或单视图聚焦 | ROI 分组、搜索、显隐、Solo | ROI UID/number、颜色、位置 | 轮廓复核与定位 |
| Dose & DVH | Dose-CT overlay + DVH 双栏；支持 DVH 放大 | RD/ROI/等剂量级选择 | 单位、归一化来源、有效覆盖、统计 | 计划剂量与定量分析 |
| 3D | 单独大 Viewer | 结构可见性/相机层 | 透明度、线宽、视角 | 3D 线框展示；高级渲染另立项 |
| Data | DICOM 对象树、引用链、几何/异常报告 | Study/Series/RS/RP/RD | SOP/Series UID、frame reference、来源 | 导入、选择、刷新和数据核查 |

**推荐默认布局：** 顶部 Study/Plan 上下文与 Tab；左侧约 240–280 px 可折叠栏；中央可拆分 Viewer；右侧约 260–320 px Inspector 默认收起；底部约 28–36 px 状态栏。以上尺寸是设计起点而非实测最佳值，必须按 1440×900、Retina、较小分辨率进行交互测试。

**Viewer presets：** Quad、Axial Focus、Dose + DVH、3D Focus、DVH Focus。支持双击最大化/恢复、分割条调整与 Reset Layout；布局更改只改变呈现，不能重新 Load CT/RS/RP/RD。

### 13.2 状态结构和交互不变量

- `StudySession`：只保存领域数据快照引用/对象身份和医学来源。
- `WorkspaceState`：当前 Tab、panel open/width、split 位置、每个 viewport 类型、布局 preset；未来可持久化用户偏好。
- `ViewState`：当前 slice plane、zoom/pan、WW/WL、overlay、DVH 曲线单位及范围；同 patient-space focus 可以跨 Viewer 联动，但不要无条件同步 zoom 或所有图层配置。
- `SpatialFocus`：患者坐标 + revision；必须建立像素↔患者坐标有效映射，非均匀几何或未配准数据须阻止错误同步。
- UI 请求：requested slice vs displayed slice、loading/incomplete/failed 态与 `session generation + ticket`；防止新标签对应旧影像。
- ROI UI 选择：使用 `(struct_uid, roi_number)`，避免名称冲突；支持分组、搜索、批量显隐、Solo、Locate。
- Dose/DVH：选中曲线可高亮对应 ROI；统计与 CSV 冻结的来源可追溯；不完整覆盖及相对 grid max 归一化在界面可见。
- Tab 切换不重新扫描/解码、不清空全部 derived cache；不可见视图可以停止 repaint 或低优先级任务，但保持必要的资源引用与恢复状态。

### 13.3 首版功能保留检查（不能被 GUI 重构回归破坏）

- Axial/Coronal/Sagittal、窗宽窗位、二维 ROI 轮廓、RT 对象选择及无 RD 模式。
- 多级等剂量线、批量显隐、颜色、grid max 相对百分比来源提示。
- DVH 累计/微分、Gy/%、cm³/%、tracker、legend、statistics、CSV。
- 3D 轮廓线框、相机交互；不将其误称为 surface rendering。
- 异步任务、取消、generation 隔离、缓存、旧协议对照与异常路径。

## 14. 推荐的代码组织与低风险迁移边界

下面为**建议模块边界**，不要求在一个 PR 中同时迁移；现有文件路径以第 3/6 节记录为准。

```text
rust-core/                         # 不依赖 GPUI/Metal
  src/dicom_parser.rs              # 渐进分离 scan/index/decode
  src/session.rs                   # StudyStore + Snapshot facade
  src/geometry.rs                  # 建议新增，统一空间映射
  src/roi_index.rs                 # 建议新增，contour/ROI 局部索引
  src/dvh_calculator.rs            # 保留 reference + optimized 策略
  src/slice.rs                     # 区分 plane sample / isolines
rust-compute/                      # 建议新增：PoC 成功后建 crate
  src/backend.rs
  src/cpu/{mod.rs,dvh.rs,resample.rs}
  src/metal/{mod.rs,resources.rs,dvh.rs}
rust-ui/
  src/app.rs                       # 逐步瘦身：app shell + 组合
  src/tasks.rs                     # 沿用现有 worker/lane + failure
  src/cache.rs                     # CPU/GPU 预算、生命周期联动
  src/workspace/{state.rs,layout.rs,navigation.rs}
  src/components/{roi_explorer.rs,inspector.rs,toolbar.rs}
  src/views/{overview.rs,structures.rs,dose_dvh.rs,three_d.rs,data.rs}
  src/render/{viewport.rs,resources.rs}
rust-grpc/                       # 对照与回退；不急于删除
```

新建 `rust-compute` 之前，建议先以现有 `rust-core` 测试确认 API/语义，且评估是否只需一个内部 backend 模块；避免过度 crate 化。UI 不应直接依赖 `rust-core` 的 DICOM 文件扫描实现细节。

## 15. 可执行实施路线：按合并单元交付

所有阶段默认遵守：`cargo fmt --check`、`cargo test --workspace --locked`、`cargo clippy --workspace --all-targets`（对既有告警分类而非直接扩大忽略）、合成/匿名医学回归以及关键 UI 冒烟。每一阶段应冻结可复现提交、测试数据版本和 benchmark 结果；没有数据时标记“未测”，不写具体加速百分比。

### Phase 0 — 基线冻结、回归与正确性门禁（先行，不可跳过）

**输入：** 本文 pre1 状态及 `ca2dc0f`，需要本地仓库、合法匿名研究和独立参考。

1. 将未提交 pre1 变更整理/冻结为可识别提交，记录 lockfile、构建 profile、macOS/CPU/GPU、数据集 checksum；留存旧版 A/adapter B/GPUI C 发行物或运行入口。
2. 构建测试矩阵：均匀/非均匀 RD frame offset、首 offset 非零、递减、旋转/各向异性、多 CT/MR series、ROI 同名、多 RS/RP/RD、剂量超边界、无 RD、损坏文件。
3. 为 geometry 与 dose sampling 定义“支持/拒绝”矩阵；不支持案例 fail-closed，不接受静默错位。
4. 区分剂量归一化来源（grid max、prescription 等）与有效 DVH 体积/总 ROI 体积；明确显示和 CSV/附属来源清单。
5. 补 requested/displayed frame identity、导出冻结 snapshot、worker panic/submit reject、export FIFO/拒绝重复操作及失败 UI 终态。
6. 记录端到端阶段耗时及内存、GPU image atlas 退休路径，做 1,000 次窗位/滚片及 10 次 study 切换压力用例。

**Done 定义：** 上述异常输入有确定结果；实际参考数据回归差异可解释；失败不会把旧图/旧数据伪装为当前结果；无 silent export loss；A/B/C 基准能重复执行。**阻断：** 医学几何或来源不明，不能进入 GPU 定量路径。

### Phase 1 — 数据模型与生命周期（先不大改 UI）

1. 增加 `StudyStore` 元数据索引与 typed references；先包裹已有 `session.rs` 快照，再渐进迁入，避免大规模一次性替换接口。
2. 把 metadata scan、series selection、decode 责任分开；有界并行解码，保留体素与真实 frame geometry；避免导入阶段生成全体积 RGBA/f32 中间副本。
3. 形成 content revision、geometry revision、algorithm revision 与 session ticket 的两套 key 机制；测试 RS A→B→A、RD A→B→A 的缓存复用。
4. 为不同缓存编写预算统计和 trace（CPU payload+capacity、Arc/inflight snapshot、GPU residency、主动 retired buffers）；关联 UI 图像 LRU/atlas 卸载。
5. 创建 Study/RS/RP/RD 加载、切换、刷新、取消、失败事务测试，证明 CT 无重复解码且旧会话不混入新结果。

**Done 定义：** 切 Tab/窗位/ROI 显隐只改变显示态；已加载 CT 不因 RT 切换重新解码；缓存的可复用和失效行为有测试；研究切换后内存进入可解释的稳定区间。

### Phase 2 — CPU 计算路径与端到端观测

1. `dvh_calculator.rs` 增加 bounds/local mask/sparse index 实现，通过功能开关保留原 reference。
2. 先比较单线程稀疏版，再在热点明确时加入有界 Rayon + 局部 histogram；报告大/中/小 ROI 和多 ROI 数据。
3. 为 `plot.rs`/`dvh_stats.rs` 建立 derived series/metrics 的 revision cache，避免在 mouse move/paint 或统计窗通知时反复复制排序。
4. 分离 `slice.rs` dose plane 缓存与 iso-line 生成策略，仅在 level 数值更新确实造成热点时启用；保留现有几何命中时跳过重采样的路径。
5. 对 CPU-only 优化执行真实研究回归与负载测试，记录 p50/p95、内存与取消时延。

**Done 定义：** 不改变既有采样/分箱/边界语义；改进可由 CI 回归和真实 benchmark 证明；若某优化无收益或破坏内存预算则回退。

### Phase 3 — GPUI Workspace / 可复用 Viewer（可在 Phase 2 后段并行）

1. 从 `app.rs` 先抽离 `WorkspaceState`、layout preset 与导航；保留原三视图和 DVH 实现，避免同步重写算法。
2. 建立 Overview/Structures/Dose & DVH/3D/Data Tab shell；按上文表格放置上下文控件和可折叠 Inspector。
3. 将已有 slice、3D、DVH 绘制封装为可复用 Viewer，支持 Quad/Focus/Dose+DVH，最大化、分割比例调整与 reset。
4. ROI Explorer 支持 typed identity、Targets/OAR 分组（可按用户定义/标签，不能靠 ROI 名称盲猜类别）、搜索、Solo、显隐；保留原批量显隐。
5. 同步 patient-space focus 与光标 readouts，必要时显示未配准警告；Tab 返回时恢复当前 ViewState，不重复加载/重计算。
6. 验证键鼠、Retina/HiDPI、较小窗口、DVH tracker 与 CSV、无障碍焦点、布局持久化（最后一个可后移）。

**Done 定义：** 既有 GUI 功能对等无回归；切换 Tab 的 reload/decode 次数为零；显示帧标签与内容一致；主要操作路径清晰、中央影像区域可扩展；用户测试能完成预定义任务。

### Phase 4 — GPU CT/RTDOSE 显示 PoC 与分批接入

1. 先独立验证当前 GPUI backend 与 Metal texture 的可用路径、线程约束与退休方法，明确 full volume vs slab vs fallback 的选择规则。
2. 使用固定小/中/大体积，在 Axial 单视图试验 GPU WW/WL、LUT；在相同输入下比较 CPU RGBA 输出与像素一致性（定义色值容差）。
3. 加入物理坐标映射的 dose overlay 与采样，验证 CT/RD orientation、spacing、frame positions、边界及 grid max 归一化提示。
4. 再扩展三正交 MPR；把交互采样留在 GPU，尽量避免每帧读回完整像素；实现明确的不可用/设备失败 CPU fallback。
5. 与 Phase 0/2 基线比端到端 p95、CPU 占用、GPU residency、频繁窗位/滚片时资源退休；若接入需要超出可控风险的私有 renderer hack，止于 PoC。

**Done 定义：** 医学空间/图像差异均在约定容差内、稳定性合格，且真实操作确有受益，才默认开启 GPU 显示；否则保留 CPU 路径。

### Phase 5 — GPU DVH / GPU 3D 选择性推进

1. CPU optimized 成为基线后，抽象 DVH compute backend 并基于相同 ROI sparse representation 实验 GPU dose sampling + histogram reduction。
2. 先控制 bin 数、workgroup histogram 与 GPU 同步，再比较 GPU 首次上传与重复计算两种场景；不预设所有 ROI 都更快。
3. 加入 CPU reference、CPU optimized、GPU accelerated 三种可选路径及按结果规模自动选择的实验开关。
4. GPU 数值回归、覆盖率、导出完全合格后才考虑生产默认；如没有稳健收益不增加长期维护负担。
5. 3D 相机操作只有在大线框 profile 显示 CPU 投影/绘制是真瓶颈时，才实验 vertex buffer/GPU 投影；surface/volume rendering 另建议题。

**Done 定义：** 给出适用负载边界、端到端收益、精度与内存代价；失败路径有 CPU fallback；不增加 GUI 卡顿或医学误导。

### Phase 6 — 发布、回归与旧版退役评估

1. 复测 A/B/C 及 GPUI CPU/GPU 各模式，按相同数据、机器、构建 profile 报告差异与来源。
2. 全部 tab、鼠标交互、导出、取消、设备错误、内存压力、低配置 macOS 实机、签名/公证/安装路径回归。
3. 审视 `rust-grpc` 和 C# legacy 的真实需要；只有功能、数值、性能、平台和回退条件全部通过，才提出单独退役变更。

## 16. 第一批可直接创建的任务/PR（建议严格按依赖合并）

| ID | 推荐代码范围 | 可执行改动 | 验证产物 | 前置 |
|---|---|---|---|---|
| RT-001 | root docs/tests/bench | 固定 A/B/C 构建及数据集、分阶段耗时 tracing | 基线报告、脚本、原始结果 | 无 |
| RT-002 | `dicom_parser.rs` + tests | CT series 分组与 RT 引用/剂量 geometry 支持矩阵；拒绝不支持输入 | 合成几何与真实匿名回归 | RT-001 |
| RT-003 | `session.rs`, `app.rs` | displayed/requested slice、源快照导出元信息、failed ticket | UI 延迟/失败注入测试 | RT-001 |
| RT-004 | `tasks.rs`, `cache.rs`, export | worker 错误终态、导出 FIFO/明确拒绝、GPU image 资源退休 | stress/注入测试 | RT-001 |
| RT-005 | `session.rs`, parser | StudyStore + Arc object registry + content revision，不改外部 UI 功能 | 切 RT 重解码计数、A→B→A 测试 | RT-002/003 |
| RT-006 | `dvh_calculator.rs` | ROI bounds + local/sparse mask + reference 对照 | DVH per-bin/coverage 数值差、RSS/time | RT-002/005 |
| RT-007 | `plot.rs`, `dvh_stats.rs`, `app.rs` | prepared curve/metrics revision cache | mouse move/paint/statistics bench | RT-001 |
| RT-008 | `workspace/`, `views/`, `app.rs` | Tab shell + reusable viewport + layout presets | UI 功能矩阵、无重复 load | RT-003/005 |
| RT-009 | `components/`, `view_math.rs` | typed ROI Explorer、Inspector、空间焦点同步 | ROI 同名、物理坐标和切换测试 | RT-002/008 |
| RT-010 | isolated Metal PoC + `render` | 单视图 CT texture/WW-WL；后续 RD overlay | GPU 接口适配性与 A/B 帧基准 | RT-002/004/005 |
| RT-011 | compute backend | GPU DVH histogram PoC；CPU fallback | 三后端精度/性能矩阵 | RT-006/010 |
| RT-012 | scripts/QA/docs | 全工作区发行/运行/回退验收 | 发布检查清单、可复现实验 | 以上相关任务 |

每个 PR 最好只跨越一条业务边界：保持“单 PR 可回退”，不把 StudyStore、GPU renderer、Tab UI、DVH 数值改变压到同一次提交里。

## 17. 决策指标、验收门槛和风险控制

### 17.1 指标定义（目标数值在基线测量后填写，不虚构承诺）

| 指标 | 数据采集方式 | 初始验收原则 |
|---|---|---|
| 首帧时间 / 完整加载时间 | scan、decode、snapshot commit、first present 分段 | 新路径无无法解释退化；与 A/B/C 同负载比较 |
| 滚片/窗位 p50、p95 | event→present + GPU upload + cache hit/miss | 对比 baseline，并检查序号/画面一致 |
| DVH 首次与重复计算 | ROI 数、体素数、bin 数、完整端到端时间 | 数值等价，且报告小/大 ROI 适用边界 |
| 剂量和几何正确性 | 坐标测试、frame offset、reference DVH、coverage | 无静默错误；不支持情形阻断定量分析 |
| 内存 / GPU 资源 | RSS、GPU resident bytes、in-flight snapshots、texture retirement | 压力测试后可解释地达到稳定区间 |
| UI 功能完整性 | 逐项自动/手动工作区验收 | 上文首版既有功能全部保留 |
| 导出语义 | 输出内容 + frozen sources + 双保存冲突 | 不静默丢失、来源可追溯 |
| 失败路径 | worker panic、满盘、取消、切换 study、设备不可用 | 明确终态、可恢复、不显示错源结果 |

可将 60 Hz 的约 16.7 ms 作为 UI 帧时间参考预算，但不是当前实测值，更不能对 DICOM 导入/DVH 后台任务套用该时限。医学数值容差必须在测试前约定，不能为满足 benchmark 临时放宽。

### 17.2 决策门禁

- **G0 医学正确性：** 不通过不得默认启用新的 dose/DVH GPU 路径。
- **G1 生命周期：** 不通过不得扩大图片/纹理驻留或新增无预算 GPU cache。
- **G2 CPU 基线：** 未定位热点/未优化 ROI 局部遍历，不进入默认 GPU DVH。
- **G3 GPUI 渲染互操作：** 不能稳定共享 GPU 资源就保持 CPU/GPUI fallback，不硬绑不稳定私有 API。
- **G4 UI 功能对等：** Tab/Viewport 重构不得删除既有 DVH、统计、CSV、等剂量线和三维线框能力。
- **G5 发布/旧版退役：** A/B/C 对照、真实匿名数据及平台验收完成前保持 legacy 回退。

### 17.3 主要风险及处理

1. **几何错配：** `GridFrameOffsetVector`、多影像序列、不同 Frame of Reference；采用显式支持矩阵、引用校验、fail-closed。
2. **CPU/GPU 数值偏移：** 浮点插值、histogram 并行归并、边界 bin；保留 CPU reference、冻结测试集、记录差异与容差。
3. **资源双份占用：** CT/RD CPU+GPU、缓存+任务快照+旧 session；统一预算、增量上传、GPU retirement。
4. **worker 超额并发：** 原固定 worker + Rayon + GPU queue 同时争资源；统一并发预算，后台任务可取消/降优先级。
5. **UI 假同步：** 标签已更新而影像仍旧、跨空间未配准；displayed frame 与 requested frame 分离，协调 patient-space focus。
6. **库/依赖升级不稳定：** 保留 GPUI 版本与 feature flag，单独 PoC、独立回退；升级不能充当性能优化的替代实验。
7. **架构过度设计：** StudyStore + compute crate + Workspace 不要一次重写；先 facade，再抽模块，再迁实现。

## 18. 推荐首次迭代：严格按顺序开始

- [ ] **第一周期开工清单 A：** 冻结版本/数据集，搭建 request→present tracing 和 A/B/C 性能脚本（RT-001）。
- [ ] **开工清单 B：** 明确 CT series、RS/RP/RD 引用、dose geometry 支持矩阵；先把危险输入变成显式拒绝或警告（RT-002）。
- [ ] **开工清单 C：** requested/displayed 帧标识、导出来源快照、worker 失败终态、保存副作用队列（RT-003/004）。
- [ ] **随后：** 落地 StudyStore facade、缓存 key/预算，再做 ROI Sparse DVH 与曲线准备缓存（RT-005/006/007）。
- [ ] **之后并行：** GPUI Workspace/Viewer 组织重构（RT-008/009）和独立 Metal WW/WL PoC（RT-010）；两者不在同一 PR 混改。
- [ ] **最后决策：** 根据 CPU optimized 与 GPU PoC 的真实性能和临床语义回归，决定是否实施 GPU DVH 和 GPU 3D（RT-011）。

### 建议的一次性给开发 Agent 的任务说明

> 以 `updat.md` 第 10–18 节为执行规范，以第 1–9 节为已知 pre1 事实基线。不要重新实现已有 `Arc` 快照、worker lane、几何 LRU、CSV/DVH 功能，也不要同时重写 GPU、UI 和 DICOM parser。首先仅完成 RT-001：冻结实际源码提交/构建配置和合法匿名数据集，增加 request→enqueue→start→compute→commit→present 的可复现 profiling，输出 A/B/C 的冷/热对照脚本与报告模板；不改变医学算法或 GUI 行为。执行测试、列出未覆盖的真实数据验证，并提交下一项 RT-002 的差距清单。后续每项按依赖独立 PR、独立验收，遇到不支持的剂量几何不得静默猜测。

**最终执行判断：** 优先统一“数据身份 + 物理几何 + 资源生命周期 + 可观测性”，其次实现可量化的 CPU 优化和任务型 GPUI 工作区，再以独立 PoC 逐步引入 GPU 显示与 DVH。真正的验收是正确、响应稳定、内存可控、功能对等、发布可回退，而非仅仅“Rust 单语言”或“使用了 GPU”。
