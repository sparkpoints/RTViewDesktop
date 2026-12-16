# GUI 优化 Plan（借鉴 rust-dicom-station）

参考对象：`alexprotom/rust-dicom-station`（egui/eframe，浅克隆于 `/tmp/rust-dicom-station`）。
本项目的对应实现位于 `rust-ui/src/`（GPUI / gpui_kit）。

## 1. 现状对照

| 维度 | 本项目（RTView-GPUI） | rust-dicom-station | 差距 |
|---|---|---|---|
| 主窗口 | 工具栏 → 工作区 Tab（概览/结构/剂量与DVH/3D/患者数据）→ [侧栏 280px \| 中央区 \| 检查器 260px] → 状态栏（`app.rs:4197 render`） | 菜单 → 工具栏 → 左数据树 → 中央工作区 → 右模块面板 → 状态栏 | 结构相近，右侧是静态检查器而非可配置模块 |
| 数据管理 | 单患者/单研究（`StudySession`），工具栏导入；"患者数据管理"Tab 为只读展示卡片（`patient_data_view` `app.rs:3772`） | `LoadedStudy` 并行数组；左树 patient>study>modality>series；跨工作区复制/移动（`SubsetMasks` 引用链连带）；会话恢复 | 无多患者列表、无加载队列/进度、无树内操作 |
| 树状选择 | `DisplayNode` 树（`display_tree.rs`），侧栏 DisplaySet 页 + Data Tab 展示；选中经 `RtSelection` 驱动视图 | 树模型每次变更构建一次并缓存（`tree_layout` + gen 计数）；键盘方向键/F2/Delete；延迟动作帧末统一分发；点击计划行打开附加面板（`object_view.rs`） | 无缓存模型、无键盘导航、无树内右键操作、无对象详情面板 |
| 右侧模块 | 检查器（固定内容：计划信息/选中 ROI/分组）+ DVH 只能整体切布局模式 | `Module` 枚举 15 项，`Module::ALL` 顺序 = 面板顺序，`module_section()` 单一分发；开/关持久化（`module_* = on|off`）；展开状态记忆；`reveal_module` 可"打开并滚动到"；`Focus` 联动（展开区段的关注结构在视图中加粗） | 右侧不可配置、模块不可折叠、无联动高亮 |
| 任务调度 | `CpuPool`（lane 信号 + `RequestTicket` 协作取消 + `RequestTracker`，`tasks.rs`） | `Job<T>{progress, rx}` + 每帧 `poll_job` + 结果落地前**过期校验**（序列已变则丢弃）+ 加载排队 | 本项目已有对等物，缺"过期校验"与统一加载队列 |
| 缓存 | `ByteCache` LRU、`SliceCache`、`DvhCache`（`cache.rs`） | texture-key 缓存、逐 ROI `roi_stamp` 精细失效、树 Arc 缓存 | 大体对等，可借鉴逐对象精细失效 |

## 2. 优化项（按优先级分阶段）

### P1 右侧动态模块面板（收益最高）

把"检查器"重构为**模块面板**：每个模块是一个可折叠区段，用户可自选开关与顺序记忆。

借鉴点（`src/app/modules.rs`、`panels.rs`、`settings.rs`）：
- `Module` 枚举 + `ALL` 常量数组（顺序即面板顺序）+ 分组（Images/Structures/Doses/Workflows → 本项目可用：图像 / 结构 / 剂量）。
- 单点分发 `module_section(m, cx)`：新增模块 = 一个枚举变体 + 一个 match 分支 + 一个 `*_section` 函数，互不干扰。
- 模块开关写入现有 `settings.conf`（`rust-ui/src/settings.rs`，目前仅存 `lang`，扩展为键值行 `module_* = on|off`）；展开区段集合 `modules_open: BTreeSet<&'static str>` 一并持久化。
- `reveal_module(m)`：工具/菜单可请求"打开该模块并展开其区段"（如 DVH 计算完成自动 reveal DVH 模块）。
- `Focus` 联动：展开的区段声明"当前关注"的 ROI（如 DVH 选中曲线、结构列表选中项），`wire_view`/`image_view` 将对应轮廓加粗；每帧清除重设，折叠即消失。

本项目模块清单（初版 8 个，对应现有功能，不新增算法）：
| 模块 | 内容 | 现实现位置 |
|---|---|---|
| 计划信息 | 计划/CT/STRUCT/DOSE 概要 | `inspector` 上半部 |
| 结构 | 选中 ROI、颜色、可见性、分组（Target/OAR） | `inspector` 下半部 + `roi_explorer` |
| 等剂量 | 7 级等剂量输入/显示 | `dose_levels` |
| 窗宽窗位 | WC/WW 输入 + 预设 | 现工具栏 `window_controls`（可迁入或保留，二选一） |
| DVH | 曲线选择/排序/统计 | `dvh_panel` 侧 |
| 剂量叠加 | wash 透明度等 | `wash` 滑杆 |
| 导出 | CSV/DICOM 导出入口 | `export_files` |
| 空间定位 | 十字线定位/坐标 | `spatial` |

边界：DVH 曲线图本体仍走中央区布局（`Mode::Dvh`/`DoseDvh`），窄面板只放控制与统计（与参考项目把 Chart 放中央 pane 一致）；`plot.rs`/`dvh_stats.rs` 数学语义不变。

涉及文件：新增 `rust-ui/src/modules.rs`（枚举 + 分发）；`app.rs` 拆出各 `*_section`；`workspace.rs` 增加 `modules_open`/`inspector` 状态；`settings.rs` 扩展持久化；`menus.rs` 加"模块"菜单。

验收：模块开关与展开状态重启后保留；各模块区段内容与现检查器等价；`cargo test -p rust-ui` 通过（更新 `sidebar_tests`/`app_tests` 中受影响断言）。

### P2 左侧数据树增强

借鉴 `tree_model.rs` / `tree.rs` / `data_tree.rs`：

1. **树模型缓存**：`DisplayNode` 目前 `get_or_insert_with` 按 lang 失效即可，增加"引用代计数"——选择变化/重新加载时重建，语言切换不重建（label 惰性化或重建，二选一）。
2. **RT 对象分区**：study 节点下按类型分区（结构集/计划/剂量/分割），每行可显示"已加载"标记（现有 `loaded_struct` 可扩展）；计划行单击 → 在中央区打开**对象详情**（对应 `object_view`：计划事实 + 射束表，数据已在 `DicomData`）。
3. **键盘导航**：树焦点 + 方向键在同层步进、Enter 选择、F2 重命名（可后置）、Delete 移除当前对象选择（对应 `tree_focus`/`tree_key_step`）。
4. **延迟动作**：GPUI 无 egui 借用问题，可不必照搬；但树行事件仍建议聚合为 `enum TreeEvent` 于帧末统一 apply，便于批量失效缓存。
5. **引用链连带**：选择/移除序列级对象时按 UID 引用链连带（series→RTSTRUCT→RTDOSE→RTPLAN），对应 `SubsetMasks`。

涉及文件：`display_tree.rs`（模型 + 事件）、`app.rs`（`display_set` 渲染 + 键盘）、`workspace.rs`（树焦点状态）。

验收：方向键可在树内导航并驱动视图；计划行打开详情面板；缓存单测（模型构建次数）通过。

### P3 主窗口/面板设置优化

借鉴 `panels.rs` 的 `edge_panel` 与 `Settings` 持久化：

1. **边栏折叠条**：侧栏/检查器收起后保留细条 + 箭头（现 `sidebar_open`/`inspector_open` 布尔已支持开关，缺"收起后仍可点击恢复"的可见入口与拖拽调宽）。gpui_kit 已有 `resizable_panel`，可给侧栏/检查器加宽度记忆（持久化到 `settings.conf`）。
2. **快捷键**：为面板开关、模块 reveal、布局切换补全 key binding（现多数仅菜单可达）。
3. **设置持久化**：把 `WorkspaceState` 中用户偏好（布局、剂量方向、DVH 排序、面板开/关与宽度、模块开关）统一落盘，重启恢复（对应参考项目 `Settings` + 会话恢复）。当前仅 `lang` 落盘。
4. **紧凑模式**：现有 `compact` 单面板互斥可保留；补齐窗口缩放跨越阈值时自动收起非当前面板的防抖（已有 `sync_viewer_demand`，确认面板侧对齐即可）。

涉及文件：`workspace.rs`、`settings.rs`、`menus.rs`、`app.rs`（渲染与 key_context）。

验收：重启后布局/面板/模块状态恢复；窄窗口下可用细条恢复面板。

### P4 数据管理增强（中短期，可选）

按收益排序，避免一步到位照搬多工作区：

1. **导入队列与进度**：导入/解析/加载串行排队，状态栏显示进度条与取消（`CpuPool` + `RequestTicket` 已具备取消；缺统一队列与进度呈现，参考 `jobs.rs` 的 `Progress` + 加载单通道 + `pending_load` 排队）。
2. **加载结果过期校验**：长任务（DVH、切片、wash）落地前比对数据版本（`data` 的 `Arc` 指针 / 序列 UID），已更换研究则静默丢弃（参考 `slot_still_shows`）。
3. **多患者列表**（较大改动，建议独立排期）：左侧顶部加患者/研究列表（当前打开的多个 `StudySession`），支持切换/关闭/最近打开；数据模型需从单 `session: Option<Arc<Mutex<StudySession>>>` 升为 `Vec`。此项影响面大，先做 1、2。

### P5 任务/缓存模式（并入 P4，不单独立项）

- 本项目 `CpuPool`/`RequestTicket`/`RequestTracker` 与参考项目 `Job<T>` 对等，**不重写**；只补"结果过期校验"（P4-2）与统一进度呈现（P4-1）。
- 借鉴**逐对象精细失效**：轮廓/mesh 缓存按 `(RoiId, 内容 stamp)` 失效（现 `meshes` 为整表），DVH 缓存按 `(RoiId, 数据代)` 失效，避免"编辑一个 ROI 重建全部"。

## 3. 不建议照搬

- **多工作区 A–D 并排对比**、PACS 服务/MCP、工作流引擎、4D/配准/分割模块——功能域超出本项目当前范围，架构上仅"slot 化"思想可备查。
- egui 特有的 `CollapsingState`/`scroll_to_cursor`、`egui_kittest` 无窗测试——GPUI 用自己的组件与 `gpui_kit::test`（已有 `TestSupportExt`）。

## 4. 实施顺序与风险

1. **P1 → P3 → P2 → P4**（P1 立即可见收益且不动医学数据；P3 依赖 P1 的持久化扩展；P2 依赖 P1 的 `reveal_module`；P4 独立可并行）。
2. 风险：`app.rs` 4495 行，P1 拆 `*_section` 时只做函数迁移不改行为；每阶段结束跑 `rust-ui` 定向测试，最后跑 workspace 检查。
3. 边界：`plot.rs`（DVH 绘图/最近点）与 `dvh_stats.rs`（统计口径）为权威实现，所有阶段不复制、不改动其数学语义；患者 DICOM/UID 不进仓库。
