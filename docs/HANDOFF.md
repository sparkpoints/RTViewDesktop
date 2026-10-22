# RTView-GPUI 交接文档

> 2026-10-22 归档更新：主 workspace 仅保留 `rust-core` 与 `rust-ui`。旧 C#/Avalonia 客户端、gRPC adapter、协议、解决方案及启动脚本已移入 `backup/`，不参与主程序构建。下文既有验证数字和旧路径保留历史语义，不表示归档系统已重新验收；源码归档不代表医学、性能或平台退役门禁已全部通过。

> 生成时间: 2026-10-19 | 分支: `optimization/rt001-baseline`
> 目标读者: OpenAI Codex CLI

---

## 1. 项目目标

RTView 是放射治疗计划审查工具，用于加载和可视化 DICOM 医学影像数据（CT/MR 影像、RTDOSE 剂量网格、RTSTRUCT 轮廓、RTPLAN 计划）。本项目将原有的 C# Avalonia 桌面端迁移至 **Rust + GPUI** 现代桌面框架，主程序仅保留 Rust core 与 GPUI；旧版 C# UI 及其专用 gRPC 链路保存在 `backup/` 供历史参考，不再纳入主 workspace 的兼容性验证。

**核心能力**:
- DICOM 多模态解析（CT/MR/RTDOSE/RTSTRUCT/RTPLAN）
- 三方位同步切片浏览（轴位/矢状位/冠状位）
- DVH（剂量体积直方图）计算与可视化
- 等剂量线叠加
- ROI 轮廓线框与 3D 线框
- 数据导出（CSV + JSON sidecar）

---

## 2. 架构总览

```
┌─────────────────────────────────────────────────────────────┐
│                     rust-ui (GPUI Desktop)                  │
│  ┌──────────┐ ┌──────────┐ ┌──────────┐ ┌───────────────┐  │
│  │ 工作区    │  │ ROI 探索  │  │ 空间焦点  │  │  诊断追踪    │  │
│  └──────────┘ └──────────┘ └──────────┘ └───────────────┘  │
│  ┌─────────────────────────────────────────────────────────┐ │
│  │                 CpuPool (任务调度)                       │ │
│  └─────────────────────────────────────────────────────────┘ │
│  ┌─────────────────────────────────────────────────────────┐ │
│  │           ByteCache + SliceCache + StudyStore           │ │
│  └─────────────────────────────────────────────────────────┘ │
└─────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────┐
│                     rust-core (领域逻辑)                    │
│  ┌──────────┐ ┌──────────┐ ┌──────────┐ ┌───────────────┐  │
│  │ DICOM    │  │ DVH      │  │ 等剂量线 │  │ 导出/事务   │  │
│  │ 解析     │  │ 计算     │  │  marching│  │             │  │
│  └──────────┘ └──────────┘ └──────────┘ └───────────────┘  │
│  ┌──────────┐ ┌──────────┐ ┌──────────┐                    │
│  │ 3D 网格  │  │ 会话/   │  │ 内容    │                    │
│  │ 生成     │  │ 快照    │  │ 修订    │                    │
│  └──────────┘ └──────────┘ └──────────┘                    │
└─────────────────────────────────────────────────────────────┘
```

---

## 3. 模块说明

### 3.1 rust-core（领域核心）

| 文件 | 职责 |
|------|------|
| `dicom_parser.rs` | DICOM 解析入口：CT/MR 像素解码、RTDOSE/RTSTRUCT/RTPLAN 解析、几何校验、UID 引用链验证 |
| `session.rs` | `StudyStore`（共享不可变研究目录）+ `StudySession`（独立快照与 revision），Arc 共享像素/剂量数据 |
| `revision.rs` | 文件 SHA-256 内容修订，用于稳定缓存键 |
| `slice.rs` | `compute_slice`: 按方位索引 CT 体素，窗位变换，输出 u8 图像 |
| `dvh_calculator.rs` | DVH 计算：`DvhBackend::{Reference, Local}` 双后端，局部掩膜优化，Metal 实验接口 |
| `dvh_reference.rs` | DVH 参考实现（全 CT 遍历），用于一致性验证 |
| `dvh_stats.rs` | DVH 统计量（Dmean, Dmax, Dmin, Vx 等），**权威实现** |
| `marching_squares.rs` | 等剂量线 marching squares 算法 |
| `mesh_generator.rs` | 3D 轮廓网格生成 |
| `export.rs` | CSV 导出（九列），含电子表格安全中和 |

### 3.2 rust-ui（GPUI 桌面端）

| 文件 | 职责 |
|------|------|
| `app.rs` | 主应用状态、路由、导出入口、workspace 集成、关闭患者失效边界 |
| `menus.rs` | 原生菜单模型、action、checked/disabled 派生与仅状态变化时同步 |
| `workspace.rs` | 五工作区导航（概览/结构/剂量+DVH/3D/数据）、独立三子页侧栏、布局记忆、可拖动分割、窄窗口适配 |
| `cache.rs` | `ByteCache`（LRU 有界缓存）+ `SliceCache`（切片帧缓存，含退役队列） |
| `tasks.rs` | `CpuPool` 线程池、lane 隔离、latest-only 调度、durable 写盘、诊断追踪 |
| `trace.rs` | JSONL 诊断追踪：请求生命周期、缓存命中、帧绘制关联、CPU/RSS 采样 |
| `draw.rs` | GPUI canvas 绘制、帧注册、paint 回调 |
| `plot.rs` | DVH 绘图：`plot_points`、`PlotBounds::from_series`、`nearest_point`，**权威实现** |
| `roi_explorer.rs` | Typed ROI 搜索、分类、分组、批量显隐、Solo |
| `spatial.rs` | 患者空间坐标映射、焦点追踪、Locate |
| `isodose.rs` | 等剂量线显示、百分比/Gy 双单位 |
| `export_files.rs` | 双文件原子导出：事务目录、独占暂存、硬链接安装、journal、恢复 |
| `camera.rs` | 3D 相机、投影、fit、最近边选择 |
| `view_math.rs` | 视图数学：点击映射、zoom/pan、坐标变换 |
| `metal_poc/` | Metal GPU PoC（feature 隔离）：WW/WL 着色器 + DVH histogram |

### 3.3 backup（旧版归档）

`backup/csharp-ui/`、`backup/RTVH.sln`、`backup/rust-grpc/`、`backup/proto/` 及两个旧启动脚本保留原旧客户端链路，不参与主程序构建、测试或打包。详见 `backup/README.md`；归档脚本不是当前可直接运行的入口。

---

## 4. 技术选型

| 维度 | 选择 | 说明 |
|------|------|------|
| UI 框架 | [GPUI](https://github.com/zed-industries/zed) | Rust 原生桌面框架，Tao 窗口 + wgpu 渲染 |
| 构建系统 | Cargo workspace | 根 `Cargo.lock` 纳入版本控制 |
| DICOM 库 | `dicom` crate | 标准库，含 DICOMDIR/像素数据 |
| 数学运算 | `nalgebra` | 矩阵/向量运算 |
| 图像缓存 | `image` crate + 自定义 ByteCache | LRU 有界，含退役队列 |
| GPU 实验 | Metal (macOS) | feature 隔离，CPU fallback |
| 序列化 | `serde` + `serde_json` | 导出 sidecar、诊断 JSONL |
| 国际化 | C1-C3 工程实现完成 | `lang.rs` 双语目录/Message；`cli.rs` 参数解析；`settings.rs` 配置读写，无新依赖 |

---

## 5. 关键设计决策

### 5.1 缓存架构
- **StudyStore**: Arc 共享不可变研究目录，按内容 revision + UID 建立稳定缓存键
- **ByteCache**: LRU 有界（默认 128/64 MiB 派生缓存），淘汰值进入退役队列
- **SliceCache**: 帧级缓存，绘制时通过 `Arc::ptr_eq` 安全释放退役帧
- **预算**: Store 默认 256 MiB、最多 16 组合，按保守 capacity 计费

### 5.2 任务调度
- **CpuPool**: 有界线程池，lane 隔离，latest-only 调度
- **FIFO**: 同 lane 合并 pending，不并发
- **Durable**: 导出等写盘任务，独占 lane，支持事务恢复
- **诊断**: `RequestTracker` 全生命周期追踪，JSONL 输出

### 5.3 DVH 计算
- **权威语义**: `plot.rs` 的绘图、`dvh_stats.rs` 的统计不改变
- **双后端**: `Reference`（全遍历，用于验证）+ `Local`（局部掩膜，默认）
- **Metal PoC**: feature 隔离，atomic histogram，不生产接入

### 5.4 导出安全
- **双文件原子**: CSV + JSON sidecar，同目录事务，硬链接安装，journal 恢复
- **电子表格安全**: ROI 名称公式前缀中和
- **来源快照**: generation/revision、UID、可见 ROI 身份与颜色

---

## 6. 已完成任务状态

| ID | 状态 | 摘要 |
|----|------|------|
| BOOT-01/02 | ✅ | 导入、构建、测试基线 |
| RT-001 | ✅ | 诊断追踪全链路（请求/worker/commit/缓存/绘制/资源采样） |
| RT-002 | ✅ | DICOM 支持矩阵（UID 校验、几何验证、单位拒绝） |
| RT-003 | ✅ | 切片状态追踪、导出来源快照 |
| RT-004 | ✅ | Worker panic 处理、导出 busy 拒绝、双文件原子保存、切片退役 |
| RT-005 | ✅ | StudyStore 共享对象、内容 revision、稳定缓存键 |
| RT-006 | ✅ | Local DVH 局部掩膜优化（与 Reference 逐点一致） |
| RT-007 | ✅ | DVH 懒缓存（绘图/边界/统计/绘制批次） |
| RT-008 | ✅ | 五工作区、上下文侧栏、可拖动分割、窄窗口、最大化 |
| RT-009 | ✅ | Typed ROI 搜索/分组/Solo/Locate、患者空间焦点 |
| RT-010 | ✅ (PoC) | Metal WW/WL（feature 隔离，CPU fallback） |
| RT-011 | ✅ (PoC) | Metal DVH histogram（feature 隔离，不接入） |
| RT-012 | 自动化已完成，验收待做 | A7b 之前的回归记录；不覆盖后续工程改动 |
| A7b | 工程实现完成 | UI 按需加载；本轮合并 desktop 库回归 106/0/1 ignored，Smoke/实机未测 |
| A4 | 工程实现完成 | 扫描对象移交解码，保留来源摘要；合并 DICOM 回归通过，内存未测 |
| A5 | 工程实现完成 | 安全输入域直出 i16、按行复制；保留 f64 严格 fallback，合成等价通过 |
| A6 | 工程实现完成 | 最多 4 worker 确定性解码，保留取消/来源复核；乱序栈回归通过 |
| A7a | 独立 core API 完成 | CT 索引/单片读取/显式物化；不接 UI/RT，默认会话仍全量加载 |
| B1 | 工程实现完成 | `d5e8c46`，侧栏患者信息/显示集/等剂量三子页；历史 app 回归 37/0/1 ignored |
| B2-B3 | 工程实现完成 | 引用链树与真实三态 checkbox/父批量；模型 6 passed，app 39/0/1 ignored；Smoke/实机未测 |
| C1-C3 | 工程实现完成 | 应用/CLI 中英双语与配置；C 阶段 desktop 库 125/0/1 ignored、CLI 5 passed，实机视觉未测；Language 菜单随后由 D2 接入 |
| D1-D2 | 工程实现完成 | macOS 原生 File/View/Tools/Language、状态门控、主窗口路由与 Close Patient；本轮 desktop 库 131 passed / 0 failed / 1 ignored、CLI 5 passed |
| E1 | 工程实现完成 | 仅移除工具栏和空研究文案中的演示入口；CLI/冒烟/演示模型及现有测试保留 |
| E2 | 文档工程完成 | 五份交接/运行/构建文档对齐；独立外部验收不勾选，最终测试结果见下方 D/E 验证记录 |

---

## 7. 待做任务

### 7.1 任务清单（TASKS.md 历史部分）

| ID | 描述 | 优先级 |
|----|------|--------|
| A4—A6 | 工程实现及定向 DICOM 回归已完成；真实性能、并发 scratch/对象临时驻留峰值待测 | 不重复实现 |
| A7a | 独立 CT 按需 API 已完成；若需桌面端全链路渐进加载，需另行设计完整卷消费者与 RT 组装边界 | 后续集成，不伪装已接入 |
| A7b | UI 懒加载已完成，合并 desktop 库测试通过；Smoke/实机验收未做 | 不重复实现 |
| B1 | 三子视图已完成：独立 SidebarTab、固定分段入口、输入/缓存/任务保留，定向回归通过；Smoke/实机未测 | 不重复实现 |
| B2-B3 | 工程实现完成：DisplaySet 引用链树、三态框及父批量；模型 6 项与 app 39/0/1 ignored 通过，Smoke/实机未测 | 不重复实现 |
| C1-C3 | 工程完成，Language 已由 D2 接入；中英真实窗口/截图/视觉待验收，历史 C 测试不替代当前实机表现 | 不重复实现 |
| D1-D2 | 工程完成；本轮自动回归库 131/0/1 ignored、CLI 5 passed；真实 macOS 菜单点击、快捷键/禁用/checked、统计窗前台路由、关闭患者待实机验收 | 只补验证，不重复工程 |
| E1-E2 | 工程及文档完成；本轮 release/Smoke/发行包未重验，历史记录不覆盖 D/E | 保留验收门禁 |
| 外部验收 | 患者/医学/临床、真实性能与资源峰值均未完成；不得以合成或历史数字关闭 | 独立测量与验收 |

### 7.2 已知边界

- **患者验收**: 所有测试为 synthetic/注入/测试平台，未做真实患者数据验收
- **GPU 显存**: `drop_image` 仅移除 atlas entry，不保证显存回收
- **原子事务**: 双文件导出支持尽力回滚，非进程崩溃级原子
- **倾斜/非均匀剂量**: 不支持，需独立几何映射设计
- **Legacy C# UI**: 源码已归档至 `backup/`，不属于主 workspace；外部退役验收门禁未据此关闭

---

## 8. 构建与验证命令

```bash
# 全量检查
cargo check --workspace --all-targets --locked

# 全量测试
cargo test --workspace --locked

# Clippy
cargo clippy --workspace --all-targets --locked

# Release 构建
cargo build -p rtview-desktop --release --locked

# Smoke 测试（需要 release 产物）
python3 -I scripts/run_smoke.py --output /tmp/rtview-smoke --timeout 180

# 定向测试
cargo test -p rtview-core --test dicom_fixture --locked   # DICOM fixture
cargo test -p rtview-desktop --locked                     # Desktop 全量
cargo test -p rtview-desktop --locked --features metal-poc # Metal PoC

# Metal DVH (需要 feature)
cargo test -p rtview-core --locked --features metal_dvh
```

---

## 9. 当前分支状态

- **分支**: `optimization/rt001-baseline`
- **RT-011 已提交**: `0eea4ce`，独立 Metal DVH histogram PoC，默认 CPU 后端不变；报告与 example 均已纳入提交。
- **A7b 已提交**: `f4a39d6`，UI 按需加载及夹具/文档适配；本轮补做 desktop 库回归通过，未做 Smoke/实机验收。
- **A4 已提交**: `9a58d59`，CT/MR 扫描对象逐片移交解码，保留来源摘要复核；本轮合并 DICOM 回归通过。临时编码像素驻留的峰值内存仍待测。
- **A5—A7 已提交**: `9ff5045`，共享严格单片解码、有界并行及独立 CT 按需 API；验证记录见下。
- **B1 工程实现（2026-10-19）**: `workspace.rs` 新增独立 SidebarTab，默认显示集；`app.rs` 抽取患者信息/显示集/等剂量子视图，只挂载当前页，固定分段按钮和关闭入口，保留五工作区上下文门控与所有原控件回调。切子页只改呈现状态，保留输入实体/草稿、数据/帧/曲线/缓存与全部 request lane 身份；不改 core/医学算法。定向 `cargo test -p rtview-desktop --lib --locked app::tests::` 为 37 passed / 0 failed / 1 ignored，覆盖真实切页、空研究、宽窄窗口与缩放矩阵；`git diff --check` 通过。未执行全 workspace/release/Smoke/人工 GUI/患者验收；保留既有 block 告警。B1 提交为 `d5e8c46`；后续 B2/B3 完成情况见下。
- **B2/B3 工程实现（2026-10-19）**: 新增 `display_tree.rs`，纯元数据派生 STRUCT→PLAN→DOSE 引用树，保留空引用/缺失/歧义节点，不在渲染中读文件或改 core。影像仅作组织容器，未加载 STRUCT 的 CT 引用不作已验证表述；真实 typed ROI 仅挂当前成功快照 STRUCT。沿用单一侧栏滚动与可变高度行，递归嵌套节点，展开和选择分离；自动/禁用剂量入口与原 `select_rt` 事务边界保留。剂量工作区的非 DOSE 祖先仅作关系上下文，不可选择。
- **B3 批量边界**: 锁定 gpui-kit base Checkbox 提供 Checked/Unchecked/Indeterminate 语义（组件层 bool Checkbox 不支持三态），禁用无已加载 ROI 的框并阻止冒泡。父框覆盖全部已加载后代，搜索/分类/折叠不缩小范围；分类框保留筛选后成员范围。混合/隐藏→全开，全开→全关；批量单次调用原通道失效逻辑、只清该列 Solo，颜色/选择/定位保持。折叠仅改呈现，新来源/Store 成功提交才清理。
- **B2/B3 验证**: `cargo test -p rtview-desktop --lib --locked display_tree::tests::` 为 6 passed；`cargo test -p rtview-desktop --lib --locked app::tests::` 为 39 passed / 0 failed / 1 ignored。首次回归暴露 ROI 子树缺测试元素 ID，已修复；新增测试使用不存在的 generation getter 导致编译失败，已改为既有 ticket 身份接口后通过。覆盖缺/歧义引用、唯一键、后代三态/折叠/搜索范围、单列 Solo、事务选择拒绝、空子树及既有宽窄布局。局部格式化及来源折叠断言补充后，最终 `cargo test -p rtview-desktop --lib --locked display_tree` 8 passed（6 模型 + 2 交互），来源/Store 切换用例单独 1 passed，验证同源保留折叠、旧结果不改折叠、新 Store 成功提交后清空。`git diff --check` 通过。保留 block 告警；未做全 workspace/release/Smoke/实机/患者/临床/性能验收，B 全部工程项完成但不关闭这些外部验收门禁。
- **C1—C3 工程实现（2026-10-19）**: `lang.rs` 的 `Lang`/`Strings`/变量模板与双语 `Message` 接入工具栏、侧栏、树、Canvas、状态/校验/原生弹窗和统计窗；默认中文，CLI `--lang cn|en` 覆盖并在正常打开窗口后持久化，help/error 顺序无关且不写偏好。`settings.rs` 配置读取失败回中文，保存保留未知项/注释，同目录临时文件 rename，拒绝非普通配置目标，无新依赖。只重绘，不重载/重算/失效/取消；原始医学文本、UID/路径、单位、导出 schema、机器日志不翻译，底层不透明诊断保留原文。已开统计窗观察语言并更新原生标题，原生确认沿用打开时语言。修复长英文工具栏的横向滚动，保留预设等控件 ID；此为 C 阶段历史记录，Language 菜单随后由 D2 接入。
- **C1—C3 验证**: 最终 `cargo test -p rtview-desktop --locked` 为库 125 passed / 0 failed / 1 ignored、CLI 5 passed、doc-tests 0，包含中英所有工作区/统计窗构建、配置隔离读写、CLI 顺序/错误、目录完整性、原文保留及切换前后数据/会话/帧/绘图 Arc、输入草稿、全部 6 lane 和导出字节一致性。新增回归的编译接口错误与缺少测试观察已修正；实际滚动失败定位到块布局，改 flex 后通过。新模块/树局部 rustfmt 与 diff-check 通过，保留既有 block 告警。未运行全 workspace/release/Smoke/中英截图/人工实机/患者/临床/性能验收，不以 headless 合成回归关闭这些门禁。
- **A5—A7 合并实现（2026-10-19）**: `image_decode.rs` 共用单片校验/转换，整个输入域安全时直出 i16 按行复制，否则保持 f64 实际样本有限值/截断前范围拒绝；BitsStored 无效值显式拒绝。完整加载最多 4 个 scoped worker 写不重叠区间、按序收集错误，全部结束后才发布，来源摘要与取消边界保留。
- **A7a 边界**: `CtSeriesIndex::open/open_with_cancel` 只建头部索引但仍读全文件作 SHA-256，与完整路径共享几何/序列/Frame/SOP 校验；`decode_slice` 只解码并复核请求片、不永久缓存；`materialize` 显式逐片生成完整 CT 卷，失败/取消无部分返回。像素错误可延迟报告；不提供文件系统原子快照、不组装 RT、不接 UI/DVH/3D。原 DicomData/StudySession 保持完整卷语义，不能宣称默认桌面已端到端渐进加载。
- **本轮合并验证**: `cargo test -p rtview-core --test dicom_fixture --locked` 21/0；`cargo test -p rtview-desktop --lib --locked` 106/0/1 ignored（需真实数据未运行）；`cargo check -p rtview-grpc --locked` 与 `git diff --check` 通过。保留 `block v0.1.6` future-incompatibility 告警。新增 3 项合成测试覆盖转换等价/越界拒绝、乱序栈确定性、按需/完整一致、全局校验、来源变更和取消；未做全 workspace/Metal/Smoke/患者/临床/性能/RSS 验证，不声称加速或省内存。
- **D1—D2 工程实现（2026-10-19）**: macOS `gpui-pre 0.3.9` 通过 `App::set_menus` 安装屏幕顶部原生菜单，不渲染窗口内 `AppMenuBar`；`set_app_menus` 不是原生路径。首个 RTView 系统应用菜单含退出；File 为导入 DICOM Cmd+O、Close Patient Cmd+Shift+W、Quit Cmd+Q；View 为 2D Cmd+1、3D Cmd+2、DVH Cmd+3、Reset Cmd+0；Tools 为 Fit All/Fit Selected/取消任务；Language 为中文/English。当前视图/语言 checked，disabled 依据 data/loading、可见线框 bounds、选中可见 ROI bounds 与普通 pending 请求。禁用项为无 handler 占位 action + disabled，避免 AppKit 自动验证重新启用，快捷键可能不显示；仅模型 state 变化时 `set_menus`。主窗根节点保留本地 action 监听并复用同一 `menu_command`，维持快捷键同步语义；全局菜单 fallback defer 定向主 window 弱 `Desktop`，统计窗在前台也路由主界面。语言切换只重绘并调用 `settings::save`，失败状态提示而不回退当前语言。
- **Close Patient 边界**: 无确认；取消普通 6 lane 并推进 generation，清研究/全部派生几何/帧/DVH/选择/焦点/搜索，更换独立 `SliceCache` 隔离旧 worker 后写，延迟 `window.drop_image` 移除 atlas 项，不承诺物理 GPU 显存释放。保留语言/布局/显示参数、已接纳 durable export 的独立冻结快照事务及忙碌位；统计窗继续观察空研究。无新增依赖或医学算法改动。
- **E1—E2 工程与文档（2026-10-19）**: 仅移除工具栏 demo 按钮与空研究提示中的 UI 演示引导；保留 `--demo`/`--smoke-dir`/`StudySession::demo`/`load_demo`/`inject_demo` 和全部现有测试。五份指定文档对齐工程完成与独立外部验收状态；D1—E2 提交合并后见 `git log --grep D1-E2`，不填写自引用 hash。
- **D/E 合并验证（2026-10-19）**: `cargo test -p rtview-desktop --locked`：库 131 passed / 0 failed / 1 ignored、CLI 5 passed、doc-tests 0；`menus.rs` 局部 rustfmt 与 `git diff --check` 通过，仅既有 block 告警。覆盖菜单 checked/disabled/可用 action、普通 pending 生命周期、关闭后的全部旧 lane 拒绝与缓存隔离、关闭期间冻结导出完成、统计窗命令定向路由和既有双语/布局/交互。首轮断言误用 `find` 已改 `try_find`；全局延迟路由与既有同步快捷键语义差异通过主窗本地监听复用同一 `menu_command` 修复，最终合并回归通过。未运行全 workspace、release/Smoke、真实 macOS 菜单点击、中英截图、患者/临床或真实性能验证；不以历史自动化替代实机/医学/性能验收，既有性能口径见第 10 节链接，无本轮前后对比数字。
- **保留的任务外改动**: `CLAUDE.md`、`backup/`、`design RT-007 implementation.md`，不并入功能提交。
- **历史测试基线（A7b 之前，不覆盖本次变更）**: 156 passed / 0 failed / 4 ignored（Metal PoC feature: 109/0/1）。
- **历史 Smoke（A7b 之前）**: 6/6 阶段，210 trace 事件，三轴缓存命中正常。

---

## 10. 文件索引

### 核心文档
- `TASKS.md` — 任务进度与检查点（权威）
- `CLAUDE.md` — 项目指令与模块边界
- `backup/optiGUI.md` — 原始优化计划（历史归档）
- `backup/optiGUI-vs-legacy.md` — 新旧版对比取证（历史归档）
- `RUN.md` — 验收命令

### 设计文档
- `docs/rt002-support-matrix.md` — DICOM 支持/拒绝矩阵
- `docs/rt008-workspace-validation.md` — 工作区验证矩阵
- `docs/rt009-roi-spatial-validation.md` — ROI/空间验证矩阵
- `docs/performance/rt006-local-dvh.md` — Local DVH 性能测量
- `docs/performance/rt010-metal-wwl.md` — Metal WW/WL PoC 报告
- `docs/performance/rt011-metal-dvh.md` — Metal DVH PoC 报告

### 脚本
- `scripts/run_smoke.py` — Release smoke 测试 runner
- `scripts/trace_report.py` — JSONL 诊断分析
- `scripts/resource_sample.py` — CPU/RSS 外部采样
