# GUI 优化 · 实施进度

> 计划：[`GUI_OPTIMIZATION_PLAN.md`](./GUI_OPTIMIZATION_PLAN.md)（P1 → P3 → P2 → P4）
> 分支：`GUIOpti`（基于 `v1.1`）
> 本文档记录各阶段「已做 / 未做 / 当前错误 / 接手指引」，随进度更新。
> 最后更新：2026-12-17

## 总览

| 阶段 | 状态 | 说明 |
|---|---|---|
| P0 交互性能优化 | ✅ 完成（代码 + 测试全绿） | save_prefs 防抖异步化、DVH 绘图逐曲线增量缓存、曲线流渲染节流；见下「P0 已做项」 |
| 性能优化第二批 | ✅ 完成（代码 + 测试全绿） | rayon 跨 ROI DVH 并行、worker 数自适应、3D 线框并行生成；见下「性能优化第二批已做项」 |
| 性能优化第三批 | ✅ 完成（代码 + 测试全绿） | 2D overlay 屏幕空间缓存（弱引用帧 + 变换复用）、roi_styles O(1) 查找；见下「性能优化第三批已做项」 |
| 性能优化第四批 | ✅ 完成（代码 + 测试全绿） | compute_slice rayon 并行、DICOM 扫描并行；见下「性能优化第四批已做项」 |
| P1 右侧动态模块面板 | ✅ 完成（代码 + 测试全绿） | 见下「P1 已做项」 |
| P2 左侧数据树增强 | ✅ 完成（代码 + 测试全绿） | 树模型缓存（引用代计数）、键盘导航、对象详情面板、引用链连带；见下「P2 已做项」 |
| P3 主窗口/面板设置优化 | ✅ 完成（代码 + 测试全绿） | 折叠条、宽度记忆（持久化）、快捷键、WorkspaceState 统一落盘；见下「P3 已做项」 |
| P4 数据管理增强 | ✅ 完成（P4-1/P4-2/P4-3 代码 + 测试全绿） | 导入队列与进度、加载结果过期校验、多患者列表；见下「P4 已做项」 |
| P5 侧栏数据树与 ROI 编辑 | ✅ 完成（代码 + 测试全绿） | RustStation 式平铺树（CT/RP/RD/RS + 复选框）、ROI 复制/删除内存工作副本、菜单模块开关、删除 Data 页、信息保护；见下「P5 已做项」 |
| 侧栏数据树重组（分组层级） | ✅ 完成（代码 + 测试全绿） | CT→RS→RD→RP 分组层级 + 引导线，选中信息右移计划信息面板，左树保持简洁；见下「侧栏数据树重组已做项」 |
| 工作区重构（2D/DVH/3D/SFRT） | ✅ 完成（代码 + 测试全绿） | 四页签取代概览，布局/剂量布局菜单合并（页面 1/2/3 预设 + 最大化/还原），工具栏下移紧凑化，图层 x/y/z 坐标显示，左栏去「患者」头；见下「工作区重构已做项」 |
| UI 文案与布局优化 | ✅ 完成（代码 + 测试全绿） | 工具栏移入页签行，按钮文案中文化，切片标题显示 cm 坐标，移除结构/导出模块，状态栏精简；见下「UI 文案与布局优化已做项」 |

## 当前状态（2026-12-16）

- **编译：通过**，无新增警告。
  `cargo check -p rtview-desktop --locked` → Finished，零警告（仅 `block v0.1.6` 的 future-incompat 提示，与本项目无关）。
- **测试：全绿（186 + 5 通过 / 0 失败 / 1 ignored）**（`cargo test -p rtview-desktop --locked`；P0 新增 2 个测试）。
- **workspace 检查**：`cargo check --workspace --locked` 有**预存在编译错误，全部在 `sfrt-core/`（SFRT 迁移工作流，untracked，非 P1 GUI 改动）**：`contour/mod.rs`、`contour/rings.rs`、`geometry/layers.rs`、`lattice/scp_ac_hcp.rs`、`scart/stv.rs`、`output/rtstruct.rs`（unresolved imports `geometry_to_contours`/`keep_poly`、unstable `more_float_constants`、`usize: Neg` 等）。`rtview-desktop` 不依赖 `sfrt-core`，故 P1 的 `cargo check -p rtview-desktop --locked` 通过。**接手 P1 后续无需处理 sfrt-core；若需 workspace 全绿，属 SFRT 工作流范围。**

### 已解决的预存在失败（非 P1 引入，随本轮一并修掉以满足 P1 全绿验收）

| 测试 | 位置 | 现象 | 根因与处置 |
|---|---|---|---|
| `app::tests::workspace_empty_and_no_dose_layouts_remain_navigable` | `rust-ui/src/app_tests.rs` | `missing ElementId Name("compute")` | 断言 `window.find("compute")`，但 `compute` 元素 ID 在全部源码中**从未定义**（`git log -S'"compute"'` 仅测试引用，`app.rs` 从未有）。初提交起即失败的死断言。改为断言实际存在的 `statistics` 按钮。 |
| `app::tests::workspace_navigation_preserves_data_frames_curves_cache_and_tickets` | `rust-ui/src/app_tests.rs` | 同上 | 同上，改为断言 `statistics`。 |

## P0 已做项（2026-12-16，代码 + 测试全绿；交互性能优化）

针对「切换结构/DVH/3D、选择 ROI、DVH 计算期间」的明显延迟，P0 消除三处主线程瓶颈（评估结论：主线程串行化是主要矛盾）：

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① **P0-1 偏好落盘防抖异步化**：新增 `PrefsWriter`（mpsc + 后台线程 `rtview-prefs-writer`，300ms 窗口只写最新一份）与 `prefs_writer_loop`；`save_prefs` 改为 send（测试构建 `prefs_writer: None` 仍 no-op）；`Drop` 先关通道再 join，退出前写完最后一批。写入失败由状态栏改为 stderr（行为变化）。② **P0-2 绘图逐曲线增量缓存**：`DvhCache` 增 `per_curve: Option<(PlotStamp, HashMap<usize, Vec<[f64;2]>>)>`（`PlotStamp = 显示设置[bool;3] + max_dose 位`）；`curves_reset` 清空；`plot_series` 满缓存命中仍返回同一 Arc，miss 时按曲线索引复用点集（批次内只追加、索引稳定），仅新曲线计算 `plot::plot_points`；`plot.rs` 数学未动。③ **P0-3 曲线流渲染节流**：新增 `last_curve_notify` 字段与 `CURVE_NOTIFY_INTERVAL`（100ms）；`receive()` 的 `Event::Curve` 分支状态同步更新不变，`cx.notify()` 节流至 ≤10Hz；`DvhDone`/取消/失败/stale 仍必 notify，最终渲染不丢；trace `FirstCurve` 标记不受影响。 |
| `rust-ui/src/app_tests.rs` | 新增 2 个测试：`dvh_per_curve_points_reuse_on_append_and_invalidate_by_stamp`（增量复用 + stamp/curves_reset 失效）、`prefs_writer_coalesces_rapid_saves_and_writes_latest`（三连发只写 1 次且为最新）。 |

### P0 关键决策记录（接手勿回退）

1. **满缓存命中必须返回同一 Arc**：`plot_series` 的满缓存路径不可破坏（`app_tests` 有 `Arc::ptr_eq` 断言）；增量只发生在 miss 路径。
2. **per_curve 失效靠 stamp + curves_reset 双保险**：显示设置（微分/相对剂量/相对体积）与 max_dose 任一变即整体重算；所有 `curves.clear()` 路径均已配对 `curves_reset`，曲线索引在批次内稳定（只追加），故 per_curve 按索引缓存安全。
3. **节流只作用于 Curve 事件**：`suppress_curve_notify` 仅跳过末尾 `cx.notify()`，trace 标记与状态字段照常；DvhDone/cancel/TaskFailed/stale 路径不受影响。测试断言 state 而非 notify，节流对既有测试安全。
4. **PrefsWriter 线程生命周期**：随 `Desktop` drop 退出（tx drop → 写完最后一批 → 线程返回）；`Drop` 中先 `tx = None` 再 join，避免死锁且保证退出时偏好不丢。`settings::save(lang)`（菜单切语言）仍为同步一次性写入，未改。
5. **P0 未动**：`plot.rs`/`dvh_stats.rs` 数学、2D overlay 逐帧变换——rayon DVH 并行、worker 自适应、3D 线框并行已由「性能优化第二批」完成；overlay 屏幕空间缓存已由「性能优化第三批」完成，「隐藏时保留 painted_frames」经评估否决（与退役帧回收不变量冲突，见第三批决策记录）。

## 性能优化第二批已做项（2026-12-16，代码 + 测试全绿；rayon 并行与 worker 自适应）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-core/Cargo.toml` / `rust-ui/Cargo.toml` / `Cargo.lock` | 新增 `rayon = "1"`（锁定 1.10.0）。 |
| `rust-core/src/dvh_calculator.rs` | `compute_local_histograms` 的 ROI 循环改为 rayon **跨 ROI 并行**：每 ROI 的掩膜/采样/histogram 计算包进 `compute_one` 闭包（单 ROI 内部扫描与 f32 累积顺序不变），`par_iter().map().collect()` 后**按输入顺序** `on_roi` 回调、回调间检查 cancel。`dvh_equivalence`（Local vs Reference 逐曲线相等、重复/缺失 id 语义）与 `cooperative_cancel`（回调内置 cancel → 恰好回调 1 次）保护。 |
| `rust-ui/src/app.rs` | ① `default_worker_count()`：`available_parallelism` 核数-1 钳制 1..=6，失败回退 3；`CpuPool::new(10, …)` 改用之。② `request_projection`：未缓存 ROI 的线框生成改 rayon 并行（`par_iter` + `Result<HashMap>` collect 短路取消），输出保持 ids 顺序，ROI 缺失跳过语义不变。 |

### 性能第二批关键决策记录（接手勿回退）

1. **只跨 ROI 并行**：单 ROI 内 f32 histogram 累积顺序必须不变（`dvh_equivalence` 对照 Reference），不做 ROI 内并行。
2. **回调顺序与取消语义保留**：收集后按输入顺序回调、回调间 `check_cancel`——`cooperative_cancel_cpu_operations_and_per_roi_callback`（回调内 cancel → received==1）与 dvh_equivalence 的重复/缺失 id 用例均通过。
3. **行为变化**：DVH 曲线由“计算中逐条流式送达”变为“全部计算完成后一次性按序送达”（配合 P0-2/P0-3，渲染成本已降至一次最终重绘）；计算期间取消不再送达部分曲线（UI 侧 cancel 本就会清空）。
4. **worker 自适应**：测试均显式 `CpuPool::new(7, 1)` 等，不受 `default_worker_count` 影响；生产/冒烟按机器核数。
5. **rayon 全局池**：DVH（core）与线框（ui）共享 rayon 全局池（惰性、核数线程）；CpuPool worker 仅作驱动，无嵌套死锁。
6. `prepare_dvh_histograms`（RT-011 实验路径）同享并行：Indices 变体全量驻留内存至回调结束（默认 Volumes 路径每 ROI 仅 bin_count×4B，可忽略）。

## 性能优化第三批已做项（2026-12-16，代码 + 测试全绿；2D overlay 屏幕空间缓存）

针对「切换结构/DVH/3D、选择 ROI、DVH 计算期间」的残留延迟：覆盖层每帧对全部 ROI/剂量轮廓点重复 `image_to_screen` 并分配 Vec，且 ROI 样式为 O(ROIs) 线性查找。本批消除这两处每帧重复工作。

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① 新增 `OverlayScreenCache`（`Weak<SliceFrame>` + `ViewTransform` + `roi_points`/`dose_points` 屏幕点阵，与 `frame.geometry` 轮廓平行）与 `Desktop.overlay_screen_cache: Rc<RefCell<[Option<OverlayScreenCache>; 3]>>`（每轴单槽，最后使用 wins）。② `invalidate()` 同步清空缓存（数据变化时释放引用、防 stale 回退）。 |
| `rust-ui/src/slice_view.rs` | ① `roi_styles` 由 `Vec` 线性 `find` 改为 `HashMap<RoiId, (Rgb, bool)>` O(1) 查找。② overlay 闭包：`frame`（弱引用 upgrade + `Arc::ptr_eq`）与 `transform`（bounds/image_size/zoom/pan）均未变时复用缓存点阵，失配才以 `image_to_screen` 重建（同一数学函数，语义不变）；剂量等值线可见性过滤逻辑不变（点可缓存，过滤留在绘制循环）。十字线/文本/trace 未动。 |

### 性能第三批关键决策记录（接手勿回退）

1. **缓存必须持弱引用**：`OverlayScreenCache.frame` 为 `Weak<SliceFrame>`——持强引用会延长帧生命周期，违反 `retired_slice_frame_releases_only_frames_no_longer_displayed` 强制的「退役帧必须回收 atlas 条目」不变量（该测试在 `frames[0]=None` + 切模式后断言 `!has_image_atlas_entry` 且 `uploaded_images.is_empty()`）。
2. **隐藏时不保留 painted_frames（评估后否决）**：原计划 `sync_viewer_demand` 隐藏时保留 painted_frames 以加速重显——但 painted 的强引用同样阻止回收（同上测试失败），且无实际收益：`frames[axis]` 隐藏时从不清空、candidate 恒派生自 `frames[axis]`，保留 painted 不改变重显路径。「重显零重变换」收益已由 overlay 缓存覆盖（帧被 `frames[axis]` 持活，弱引用 upgrade 成功即命中）。
3. **缓存键 = (frame Arc 指针, ViewTransform)**：`ViewTransform` 派生 PartialEq 且字段恒有限（`new` 对 zoom/pan 消毒），`==` 安全；帧按 `Arc::ptr_eq` 比较（SliceFrame 不可变）。不用 ImageKey 作键（visible_rois 多变，会造成无谓失效）。
4. **失效点**：`invalidate()` 必清（数据变化 + 释放内存）；切片/缩放/平移/边界变化由指针或 transform 失配自动重建；ROI 可见性变化触发新切片请求（visible_rois 属 ImageKey）→ 新帧 → 自动重建。stale 判定必须先于点阵使用（`get_or_insert_with` 新建槽位后必须重建点阵，否则空点阵索引 panic——首批实现踩坑）。
5. **单槽缓存足够**：每轴一槽、最后使用 wins；点阵有界（每轴一帧轮廓），帧被替换时旧点阵随旧条目释放。

## 性能优化第四批已做项（2026-12-16，代码 + 测试全绿；compute_slice rayon 并行 / DICOM 扫描并行）

针对「CT 层浏览、选择层按钮拉动明显跳跃」：冒烟 trace 显示 `compute_done_to_commit` p95=161ms（worker→UI 异步派发，主线程忙时排队）、`commit_to_paint` p50=33.7ms——延迟主体在事件返回 + 帧/渲染管线而非计算本身。本批压缩每帧 `compute_slice` 与 DICOM 扫描的计算负载，减轻主线程事件循环压力。

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-core/src/slice.rs` | ① `compute_slice` 像素提取 + W/L 窗宽窗位融合为单次 rayon 并行遍历（按行 `par_chunks_mut`，消除中间 `Vec<i16>`）；② ROI 轮廓提取改 `par_iter().map().collect()`（保持 visible_rois 顺序与每 ROI 轮廓顺序）；③ 剂量重采样改行并行填充扁平 `Vec<f32>` + `Array2::from_shape_vec`（行互不重叠，拷贝可忽略）；④ 等值线改 `par_iter()` 逐 level MS 运行（保持 dose_percentages 顺序与 level 内段顺序）。cancel 语义不变：行/ROI/轮廓/level 均保留 `check_cancel`，`try_for_each`/Result collect 短路调度。新增 `#[ignore]` 合成基准 `bench_realistic_compute_slice_breakdown`（512×512×200 CT + 512×512×120 剂量 + 20 ROI×30 轮廓）。 |
| `rust-core/src/dicom_parser.rs` | `load_folder_with_cancel` 扫描阶段并行化：目录遍历（WalkDir）保持串行收集路径，逐文件 open+SHA256+解析/分类交给 ≤4 个工作线程（`thread::scope`，与 `decode_image_volume` 同模式）；结果按发现顺序归位（slots 按索引预分配），保证 patient_name 取首个影像文件、RT 对象顺序与串行版一致（`select_rt_objects` 回退取首个 RT 对象，顺序敏感）。无法解析的文件静默跳过（保持 `if let Ok` 语义）；cancel 逐文件检查，worker 记录 `Err(Cancelled)` 后 break。 |

### 性能第四批实测数据（合成数据，非临床验证）

| 场景 | 优化前 | 优化后 |
|---|---|---|
| compute_slice ct+dose(7)（512²） | 3.74ms | 1.43ms |
| compute_slice ct+roi+dose(7) | 3.84ms | 1.42ms |
| DICOM 扫描 247×256² CT（~31MB） | 76ms | 20ms（3.8x） |
| 总加载 247×256² CT | 137ms | 81ms |
| DICOM 扫描 131 小文件（4×4） | 4ms | 2ms（固定开销主导） |

### 性能第四批关键决策记录（接手勿回退）

1. **数学语义不变**：W/L f32 表达式、行映射（Axial/Coronal/Sagittal）、最近邻剂量重采样、MS 等值线算法均未动——只改执行方式；等价性测试（`dose_plane_three_axes_preserves_gray_flip_nearest_and_contours` 等）与 23 个集成测试全绿。
2. **顺序保持是硬约束**：扫描结果必须按发现顺序归位——patient_name 取首个影像文件、`select_rt_objects` 回退取首个 RT 对象，均顺序敏感；worker 按索引写预分配槽位，主线程按序归位并返回首个错误（与串行“首个错误即中止”一致）。
3. **线程模型**：slice 并行共享 rayon 全局池（与第二批 DVH/线框同池，CpuPool worker 仅作驱动，无嵌套死锁）；扫描并行用 `thread::scope` 独立线程（≤4），不占 rayon 池。
4. **取消语义**：协作式取消不变——扫描 worker 逐文件记录 `Err(Cancelled)` 后 break，主线程按发现顺序归位返回首个错误；在途 chunk 完成（与串行“完成当前文件再响应”一致）。
5. **decode 阶段复核哈希是有意为之**（TOCTOU 防护，`file_revision` 复核），本批未动。
6. **残留延迟在事件返回/渲染管线**：本批压缩 compute/scan 负载，但 `compute_done_to_commit` p95=161ms 与 `commit_to_paint` p50=33.7ms 仍是“拉动跳跃”的主要来源；切片预取（N±1）与渲染/派发路径优化为后续候选（见接手指引）。

## P1 已做项（全部可编译）

### 新增文件

| 文件 | 内容 |
|---|---|
| `rust-ui/src/modules.rs` | `Module` 枚举（8 变体：Plan/Structures/Isodose/Window/Dvh/Wash/Export/Spatial）+ `ALL`（面板顺序）+ `key()/label()/from_key()`；`ModulePrefs{enabled, open: BTreeSet<Module>}`（默认全开全展开）+ `focus_source()` + `open_keys()`；2 个单测。 |

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① `actions!` 增加 8 个零字段 action `RevealModule*`；② `Desktop` 新增 `module_prefs` 字段；③ 方法：`set_initial_module_prefs` / `save_module_prefs` / `reveal_module` / `toggle_module_enabled` / `toggle_module_open` / `focused_rois()`；④ 原 `inspector` 整体替换为 `module_panel`（标题"模块"，保留 `workspace-inspector`/`inspector-close` ID）+ `module_section`（折叠头 `module-toggle-<key>`/`module-hide-<key>`，单点 match 分发）+ `module_settings`（8 个 `module-enabled-<key>` 开关）+ 8 个 `*_section`；⑤ `render` 两处调用 + 8 个 `on_action`；⑥ `menu_command` 增加 `RevealModule` 分支；⑦ `DvhDone` 成功时自动 `reveal_module(Module::Dvh)`；⑧ wire_view 每帧 `focused_rois()` 加粗；⑨ 删除 sidebar 的 `dose_levels` 与 DoseLevels 分支；⑩ **本轮补上**：`isodose_section` 容器加 `.id("isodose-section")`（`test_support()` 要求元素有 ID，缺 ID 会 panic "test_support requires an existing ElementId"）。 |
| `rust-ui/src/slice_view.rs` | `slice_canvas` 轮廓加粗条件并入 `focused_rois()`（宽度 2.8）。 |
| `rust-ui/src/workspace.rs` | `SidebarTab` 只剩 `DisplaySet`（`ALL` 长度 1，ID `sidebar-display`）；删除 `has_dose_levels()`。 |
| `rust-ui/src/settings.rs` | `Preferences{lang, modules}` + `load_all()/save_all()/load_all_from()/save_all_to()`；通用 `write_replaced()`（保留无关行/注释、折叠重复键）；解析 `module_<key>=on\|off`（缺失默认 on）与 `modules_open=逗号键`（open 加载时过滤掉 disabled 模块）。原 `load/save` 行为不变。 |
| `rust-ui/src/menus.rs` | `MenuCommand` 增加 `RevealModule(Module)`；"视图"菜单新增"模块"子菜单（8 项 `RevealModule*` action）。 |
| `rust-ui/src/main.rs` | `settings::load_all()` → 语言走 `cli::parse`，模块偏好在窗口内 `set_initial_module_prefs` 注入。 |
| `rust-ui/src/lib.rs` | `pub mod modules;` |

### 测试适配（本轮修复）

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app_tests.rs` | `sidebar-dose` 点击改为 `ToggleInspector` 菜单或 `module-toggle-isodose`；布局矩阵测试去掉多余的一次 `ToggleInspector`（dose-all 与 inspector-close 同在模块面板），`widths` 改为检查器关闭时记录。 |
| `rust-ui/src/sidebar_tests.rs` | 两个 isodose 测试开头 `inspector_open = true` 并 `module_prefs.open` 只保留 `{Isodose, Wash}`（模块面板可滚动，wash 排第 6，全部展开时被滚出可视区，`visible()` 会因 clipped size 为 0 而返回 false）。 |
| `rust-ui/src/menus.rs`（tests） | "模块"子菜单插入后，视图菜单索引整体 +1：侧栏 5/检查器 6/恢复布局 8/重置布局 9/重置视图 10。 |
| `rust-ui/src/settings.rs`（tests） | round-trip 断言改为与 `open_keys()` 的"过滤 disabled"语义一致（disabled 模块的展开状态不持久化）。 |
| `rust-ui/src/spatial.rs`（tests） | case 7 显式 `frame_of_reference_uid.clear()`：SFRT 迁移把 `demo()` 的 frame uid 从空串改为 `"demo.frame"`（已识别），原用例依赖空串表示"未识别空间"。属 SFRT 改动的连带修复。 |

## P3 已做项（2026-12-16，代码 + 测试全绿）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/workspace.rs` | ① `WorkspaceTab::key()`；② `ViewerLayout`/`DoseOrientation`/`DoseImageMode`/`AnalysisMode` 各加 `key()/from_key()`（持久化序列化用）；③ `default_layout` 改 pub；④ 新增 `layouts()` getter 与 `set_layouts()`（恢复持久化布局）。 |
| `rust-ui/src/settings.rs` | ① 新增 `WorkspacePrefs{sidebar_width, inspector_width, sidebar_open, inspector_open, layouts: [ViewerLayout; 5], dose_orientation, dose_image_mode, analysis_mode, dvh_sort}`；`Preferences` 增加 `workspace` 字段（因 f32 由 `Eq` 改 `PartialEq`）；② 常量 `SIDEBAR_WIDTH_DEFAULT=280`、`INSPECTOR_WIDTH_DEFAULT=260`、`PANEL_WIDTH_MIN/MAX=200/600`；③ load 解析全部新键（`layout_<tab>` 按页存储；宽度越界钳制；枚举值回退默认；布尔只认 `"true"`）；④ save 写全部新键；⑤ 2 个新测试（缺失默认 + round-trip、非法值回退）。 |
| `rust-ui/src/app.rs` | ① `DvhNameSort::key()/from_key()`；② `Desktop` 新增 `sidebar_width/inspector_width: f32`；③ `set_initial_workspace_prefs()`（main.rs 注入，测试不读 HOME）；④ `save_module_prefs` 改名 `save_prefs()`（落盘语言 + 模块 + 工作区全部偏好，**含 `cfg!(test)` 守卫防测试写真实 HOME**）；⑤ `panel_edge()` 折叠条（16px、箭头 ‹/›、id `sidebar-edge`/`inspector-edge`、点击恢复 + `save_prefs()`）；⑥ `sidebar()`/`module_panel()` 去固定宽改 `w_full().h_full()`（宽度由 render 外层容器控制）；⑦ `render()` 非紧凑分支重构为普通 flex row：`[侧栏（开时，宽 sidebar_width）\| panel_edge(Sidebar) \| body(flex_1) \| panel_edge(Inspector) \| 模块面板（开时，宽 inspector_width）]`，**面板内容仅打开时构建**（见下方决策记录）；⑧ `menu_command` 的 Workspace*/View*/Dose*/Toggle* 分支、分析模式 tab、两处 DVH 排序按钮补 `save_prefs()`。 |
| `rust-ui/src/main.rs` | ① `cx.bind_keys` 新增：cmd-b（ToggleSidebar）、cmd-i（ToggleInspector）、cmd-4（ViewAxial）、cmd-5（ViewDoseDvh）、cmd-shift-1..8（RevealModule*）；② `view.set_initial_workspace_prefs(saved_prefs.workspace)`。 |
| `rust-ui/src/app_tests.rs` | 新增 `panel_edges_and_shortcut_bindings_restore_collapsed_panels`（折叠条出现/点击恢复 + cmd-b/cmd-i 等效性）。 |

### P3 关键决策记录（实施中踩坑后确定，接手勿回退）

1. **resizable 组不用于面板宽度**：初版复用 `h_resizable("workspace-split")` 组让侧栏/body/检查器可拖拽。gpui-base 0.7.3 的 `adjust_to_container_size`（`resizable/mod.rs` L371）在任一面板 `panel.size` 被 `update_panel_size` 闩锁为 `Some` 后（inspector 显示过一次即触发），容器任何尺寸变化（含折叠条增减 16px、窗口 resize）都会**按比例缩放全部面板**——固定宽度侧栏被连带缩小（实测 280→242.5，workspace 矩阵测试 `restored[0]≈widths[0]` 失败）。与"固定侧栏 + 弹性 body + 可隐藏检查器"模式根本不兼容，**已删除 resizable 组**（含 `workspace_split` 字段、`reset_panel_size()` 及全部调用点），改普通 flex。代价：面板宽度**不可拖拽调整**（宽度记忆 = 持久化 + 重启恢复）；如需拖拽须另做专用 drag handle，**严禁复用 resizable 组**。
2. **隐藏面板绝不构建内容**：`.visible(false)` 只控绘制，元素树仍构建。初版把模块面板做成常驻子元素，`dvh_section` 每次 render 都调 `displayed_curves()→displayed_indices()`，curves 为空时把**空索引**写进 `dvh_cache.members`；测试直接 `push` curves（不走 `curve_appended`，epoch 不增）→ 命中陈旧空缓存 → `plot_series()` 空 → `series[1]` panic（约 8 个测试失败：dvh_and_wireframe/dvh_lazy/dvh_ui_show_round_trip/export_busy×2/language_redraw 等）。修复：面板内容改为条件构建（仅 `sidebar_open`/`inspector_open` 时才构建），同时根治上述比例缩放污染。生产路径（`Event::Curve`）有失效逻辑，勿改缓存语义迁就测试。

## P2 已做项（2026-12-16，代码 + 测试全绿）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/display_tree.rs` | ① `TreeModel` 缓存：`generation` 引用代计数 + `cached` 缓存槽 + `build_count`；`nodes()` 代数匹配返回缓存 `Arc<Vec<DisplayNode>>`，否则重建并 `build_count+1`；`#[cfg(test)] build_count()/cached()`。② `TreeEvent{Toggle/Activate/Move/Clear}` + `TreeDirection{Up/Down/Left/Right}`（树行事件统一入口，帧末单点 apply）。③ `related_object_indices()`：UID 引用链连带（RTSTRUCT↔计划↔剂量，只按声明 UID 精确匹配，不猜测）+ `push_related` 辅助。④ 2 个新单测（缓存命中/失效 + 引用链）。 |
| `rust-ui/src/app.rs` | ① `actions!` 增加 6 个零字段 action `TreeUp/TreeDown/TreeLeft/TreeRight/TreeSelect/TreeClear`。② `Desktop`：`patient_tree: RefCell<Option<Arc<..>>>` 改 `tree_model: TreeModel`；新增 `tree_handle: FocusHandle`（树容器专用焦点）、`tree_focus: Option<String>`、`tree_detail: Option<usize>`。③ 3 处失效点：`set_initial_language`/`close_patient`/`Event::Loaded` 改 `tree_model.invalidate()`（后两者同时清 `tree_focus`/`tree_detail`）。④ 方法：`apply_tree_event`（单点应用 + notify）、`tree_move`（Up/Down 同层步进，Left/Right 收起/展开或升降层级）、自由函数 `flatten_visible`（展平可见树，逐子级记录直接子索引）、`object_index_for_key`。⑤ `patient_data_view` 用 `tree_model.nodes()`，计算引用链 `related: HashSet<usize>` 高亮，渲染 `object_detail`；树容器 `.id("patient-tree").track_focus(&tree_handle).key_context("rtview-tree")`。⑥ `patient_data_node`：焦点行背景/文字高亮、关联行文字色、行点击 `window.focus(&tree_handle)` + `Activate`、展开按钮走 `TreeEvent::Toggle`。⑦ `object_detail(index, cx)`（id `object-detail`，关闭按钮 `object-detail-close`）：计划/结构/剂量事实 + 已加载计划 Beam 表。⑧ `render()` 根 div 加 6 个 `on_action`（Tree* → `apply_tree_event`）。 |
| `rust-ui/src/main.rs` | `bind_keys` 新增树导航：`up/down/left/right/enter/delete/backspace` → Tree* 动作，**上下文 `Some("rtview-tree")`**（仅树聚焦时生效，不与输入框冲突）。 |
| `rust-ui/src/sidebar_tests.rs` | 5 处 `patient_tree.borrow()` 断言改 `tree_model.cached()`（`Arc::ptr_eq` 命中断言 / `is_none()` 失效断言）。 |
| `rust-ui/src/app_tests.rs` | 新增 `tree_keyboard_navigation_and_object_detail`（绑树上下文键 → inject_demo → 点击 `data-label-ct` 聚焦树 → right×3 下降 ct→RTSTRUCT→RTPLAN→RTDOSE → left 回 RTPLAN → down 同层保持 → enter 开 `object-detail` → delete 清 `tree_focus`）。 |

### P2 关键决策记录（实施中踩坑后确定，接手勿回退）

1. **树焦点用专用 `tree_handle` + `rtview-tree` 上下文键绑定**：不复用根 focus；键绑定 `Some("rtview-tree")` 只在树容器是聚焦节点祖先时匹配（dispatch path 来自 `window.focus`），避免与输入框方向键冲突。行点击需显式 `window.focus(&tree_handle, cx)`；`window.press("enter")` 走 KeyDownEvent 直接分发，绑定匹配同样生效。
2. **`flatten_visible` 子级索引坑**：子树在 `out` 中连续推送，用 `base..out.len()` 当 children 会把**整个子树（含孙级）**当成直接子级（RTSTRUCT 的 children 错成 `[2,3]`，RTDOSE 实为孙级），导致 Down 同层步进误移。修复：逐个子级在递归前记录 `child_index = out.len()` 再递归，只收直接子索引。
3. **`TreeModel::invalidate()` 同步清空缓存槽**：代数 +1 且 `cached.borrow_mut().take()`，保持 sidebar_tests 的 `cached().is_none()` 断言语义；generation 检查偏防御性但保留（PLAN 要求「引用代计数」）。
4. **面板内容仅打开时构建**（P3 决策）P2 沿用：`object_detail` 仅在 `tree_detail` 为 `Some` 时构建。
5. **已加载标记/RT 分区为既有能力**：`display_tree.rs` 的 `（当前已加载）`/`（已加载）` 标记与分区结构在 P2 之前已存在（`loaded_struct`/`contains_loaded_struct`/`loaded_relationship_warnings`），P2 未改动其语义。

## P4 已做项（2026-12-16，代码 + 测试全绿；P4-1/P4-2/P4-3）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① **P4-1 导入队列**：`Desktop.pending_loads: Vec<String>`；`request_load()`（加载中入队，否则立即 `load_folder`）与 `dequeue_load()`；`import()` 确认改走 `request_load`；`Event::Loaded` Ok/Err 分支与 `Event::TaskFailed(Load)` 分支在完成/失败/取消后出队继续；`cancel()`/`close_patient()` 清空队列；`Loaded` Err 的 `CoreError::Cancelled` 不再报为失败。② **P4-1 状态栏**：`task_indicators()`——队列计数（`load-queue`）、DVH 批次进度条（`dvh-progress`，curves/batch_ids 真实分数）、取消按钮（`task-cancel`，loading/排队/computing_dvh 时显示）。③ **P4-2 过期校验**：`Event::Curve` 第三参数携带提交时数据版本（`content_revision`）；`result_revision()` 从 Slice/Wash/Curve 结果提取版本；`receive()` 入口与当前数据比对，不一致静默丢弃并记 `StaleResult`/`Outcome::Stale`；`compute_dvh` worker 携带 revision。 |
| `rust-ui/src/app_tests.rs` | 7 处既有 `Event::Curve` 构造适配改形（携带当前数据版本）；新增 `import_queue_and_stale_data_versions_are_handled`（入队/出队/取消清空/立即开始 + 切片/色洗/曲线版本不一致丢弃 + 版本一致接受）。 |

### P4 关键决策记录（接手勿回退）

1. **数据版本 = `DicomData.content_revision`**（内容 SHA-256，含 CT/STRUCT/PLAN/DOSE 修订）：Slice/Wash 帧的 key 本就携带 `data_revision`，DVH 曲线改为事件携带；落地时与当前数据比对，不一致即弃。与票据 generation 机制形成双层防护：票据管「任务是否被取代」，版本管「结果是否匹配当前数据」，后者是对未来「数据变更未 invalidate」回归的纵深防御。
2. **`DvhDone`/`Projection` 不携带版本**：`DvhDone` 只设批次状态（数据更换必经 invalidate → generation 前进 → 票据拒绝）；Projection 不在 PLAN 清单，同由票据机制覆盖。
3. **文件级导入进度后置**：scan 阶段为 WalkDir 全量读取（分母未知），decode 阶段分母已知但需 rust-core 解析器插桩（进度句柄贯穿 `load_session_data` → `load_internal` → `decode_image_volume`），跨模块改动本轮未做；状态栏现为阶段文本 + 队列计数 + 取消按钮 + DVH 批次进度条（唯一已知分母的任务）。
4. **队列语义**：仅 `loading`（Load lane 忙碌）时入队；demo/RT 切换不入队（保持立即替换）；取消时清空整个队列（与 `cancel_all` 语义一致）。

### P4-3 已做项（2026-12-16，代码 + 测试全绿）

#### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① **患者模型**：`PatientEntry`（name/session/snapshot/objects/dose_disabled）+ `Desktop.patients: Vec<PatientEntry>` / `current: Option<usize>`；`session`/`data`/`rois` 仍是当前患者的派生状态，未升为 Vec。② **加载路径提取**：旧 `Event::Loaded` Ok 分支提取为 `apply_loaded(study, request_viewers, cx)`；Ok 分支精简为 `sync_patient_entry` → `apply_loaded` → 出队继续；`same_session_store()` 判定同 store（镜像原内联 same_store 逻辑）。③ **列表 UI**：`patient_list()`（DisplaySet 侧栏顶部，`patients` 非空时显示），行 `patient-row-{i}` / `patient-switch-{i}`（点击切换）/ `patient-close-{i}`（× 关闭），当前患者高亮。④ **close_patient 多患者语义**：非 loading 且多患者时关闭当前并切换相邻项（`index.min(len-1)`）；单患者/加载中保持原全清。⑤ **新方法** `sync_patient_entry` / `switch_patient` / `close_patient_at`。 |
| `rust-ui/src/app_tests.rs` | 新增 `patient_list_switch_and_close_routes_sessions`：异 store 追加条目、同 store 就地更新、点击列表项切换、关闭非当前项仅移除条目、关闭末项走全清。 |

#### P4-3 关键决策记录（接手勿回退）

1. **患者条目保存 `Arc` 句柄克隆**（session/snapshot/objects）：切换患者即从条目重建视图，不重新解析；ROI 显示状态**不做到 per-patient 保留**（与现有跨研究重置一致，`previous` 仅同 store 同结构时生效）。
2. **`sync_patient_entry` 判定同 store**：`same_session_store` 命中当前条目就地更新（重复导入/RT 切换不增加列表长度），否则追加并置为当前。新增患者状态必须经 `sync_patient_entry`/`apply_loaded`，不得直接改 `session`/`data`（见全局关键决策 13）。
3. **`close_patient` 保持单患者全清**：`close_patient_retires_study_and_rejects_every_stale_lane` 依赖此行为；多患者分支仅在 `!loading && patients.len() > 1` 时生效。
4. **`close_patient_at` 下标语义**：关闭非当前患者仅调整 `current`（`current > index` 时减 1）；关闭当前患者切到 `index.min(len-1)`；列表空时转 `close_patient` 全清；当前患者加载中拒绝关闭。

## P5 已做项（2026-12-16，代码 + 测试全绿；P5 #1 侧栏数据树 + 前置 #2/#3/#4）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① **侧栏数据树**：删除 `patient_info()`，`display_set` 中段重建为 `data_tree()`（id `sidebar-tree` + `key_context("rtview-tree")` + `track_focus(&tree_handle)`）；新增 `tree_node`/`tree_row_id`/`tree_expand_area`/`dose_basic_info`/`beam_info`/`object_checkbox`/`object_loaded`/`node_expandable`/`object_index_for_key`/`node_info`。② **ROI 工具栏**：`roi_toolbar`（`roi-all`/`roi-none`/`roi-copy`/`roi-del`）+ `set_all_rois`/`duplicate_selected_roi`/`delete_selected_roi`/`apply_roi_edit`（内存工作副本：重建 ROI 列表、失效网格/包围盒/DVH、更新 RTSTRUCT roi_count、请求切片与投影）。③ **键盘导航**：`tree_handle` 字段；`apply_tree_event` Activate 分支置 `tree_focus` 并 `select_rt`；`tree_move` 用 `node_expandable` 判定可展开。④ `rt_selector` 签名改 `&str`。 |
| `rust-ui/src/display_tree.rs` | 新增 `flat_tree_in`（患者根 → CT/RP/RD/RS 同级平铺，顺序 CT→RP→RD→RS）、`object_display_node`（平铺/嵌套共用，标签用人类可读 label/文件名 + 加载态，**不显示原始 UID/路径**）；`related_object_indices` 后台计算依赖用于连带高亮。 |
| `rust-core/src/session.rs` | 新增 `duplicate_roi`/`delete_roi`/`commit_roi_edit`（ROI 工作副本：克隆数据、续编号、新 content_revision、不入来源缓存）。**仅内存，不落盘**。 |
| `rust-ui/src/menus.rs` | 删除 `WorkspaceData` 命令与“患者数据管理”菜单项；`MenuState.modules:[bool;8]` + `module_enabled()`，视图→模块子菜单按启用态打勾；新增 `module_menu_checks_follow_enabled_state` 测试。 |
| `rust-ui/src/workspace.rs` | 删除 `WorkspaceTab::Data`（“患者数据管理”页）：`ALL` 5→4、`layouts:[ViewerLayout;4]`、移除 `has_rois()` 与各处 Data tab 特判。 |
| `rust-ui/src/settings.rs` | `WorkspacePrefs.layouts:[ViewerLayout;5]`→`[4]`（随 workspace.rs Data tab 删除）。 |
| `rust-ui/src/lang.rs` | 新增 ROI 工具栏/树/剂量-Beam 信息/ROI 搜索排序/曲线统计放大等双语文案 + `roi_edit_failed` 格式串。 |
| `rust-ui/src/sidebar_tests.rs` | 新增 4 测试：平铺树保留旧 ID 与加载指示、对象复选框选中 RT、键盘导航步进/展开、ROI 工具栏复制/删除内存工作副本。 |
| `rust-ui/src/app_tests.rs` | 树键格式断言改 `data:RTSTRUCT:demo.struct` 等；适配 Data tab 删除。 |

### P5 关键决策记录（接手勿回退）

1. **平铺树顺序与键约定**：CT→RP→RD→RS 同级平铺（与侧栏历史一致）；对象键格式 `"<MODALITY>:<escaped-uid>"`（`key_component` 仅转义 `%:#`），树事件用 `"data:"` 前缀区分（`Toggle("data:<key>")`）。依赖关系（RP→RS、RD→RP）由 `related_object_indices` 后台计算用于连带高亮，**不嵌套**。
2. **UID/路径隐藏（信息保护）**：树标签用人类可读 `label`/文件名 + 加载态文本，**不显示原始 UID、文件路径、序列号**；UID 仅用于内部键与加载匹配。
3. **ROI 编辑为内存工作副本**：`duplicate_roi`/`delete_roi`/`commit_roi_edit` 只改内存（克隆 `DicomData`、赋新 `content_revision`、不入来源缓存）；**切换 RT 对象即从来源重载并丢弃**，不跨会话持久、不写盘。`apply_roi_edit` 必须失效网格/包围盒/DVH 并 `tree_model.invalidate()`。**duplicate 编号对齐**：副本以 `max+1` 编号、提交后即快照最高编号，`selected_roi` 须取**快照最大编号**（非 `max+1`），否则 id 错位导致后续 delete 落空（本轮修复的差一 bug）。
4. **菜单模块开关（#3）**：`MenuState.modules` 索引与 `Module::ALL` 一致，视图→模块子菜单据此打勾；启用/停用仍由 `toggle_module_enabled` 驱动。
5. **Data 页删除（#2）**：`WorkspaceTab::Data` 及 `MenuCommand::WorkspaceData` 整体移除；`layouts` 数组 5→4，各处 Data tab 特判（`visible_viewers`/`shows_analysis_pane`/`toggle_analysis_maximized`/`set_layout`）同步删除。
6. **键盘导航经 `apply_tree_event`**：测试 harness 不激活键上下文栈（`window.press` 对 `Some("rtview-tree")` 上下文键不分发），故测试直接调 `apply_tree_event` 驱动；生产 `main.rs` 键绑定不变（树容器 `.track_focus(&tree_handle)`、行点击 `window.focus(&tree_handle)`）。
7. **gpui Div 须 `.id()` + `#[cfg(test)] .test_support()`**：无 `.id()` 的 `div()` 返回裸 `Div` 无 fluent `on_click`，且必须 `.test_support()` 才能被 `window.find`；`roi-toolbar`/树行 label 两处因此补 ID。

## 侧栏数据树重组已做项（2026-12-16，代码 + 测试全绿；分组层级 + 选中信息右移）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/display_tree.rs` | `flat_tree_in` 改为分组层级：患者根 → `group-ct`/`group-rs`/`group-rd`/`group-rp`（顺序 CT→RS→RD→RP；RS/RD/RP 组非空才渲染，CT 组恒在），组标签 `名称 (数量)`；对象行仍走 `object_display_node`，标签不带剂量后缀。 |
| `rust-ui/src/app.rs` | ① `tree_node` 加引导线（每层级 1px 竖线，`self_stretch` 拉通）；② `node_expandable` 收紧为仅 RS（已加载结构容器或已加载 RTSTRUCT），RD/RP 行不再可展开；③ `tree_expand_area` 仅 RS 保留 ROI 工具栏/表格；④ `tree_move` Up/Down 改按可见行步进（可跨分组边界）；⑤ 新增 `SelectedTreeTarget` 枚举与 `selected_tree_target()`，`plan_section` 按选中行动态显示关键信息（影像→影像尺寸/体素间距，结构集→标签+ROI 数量，剂量→剂量摘要，计划→Beam 信息）。 |
| `rust-ui/src/lang.rs` | 新增 5 条双语文案：结构集/剂量/计划/影像尺寸/ROI 数量。 |
| `rust-ui/src/sidebar_tests.rs` | 适配 3 测试：区段顺序断言改 ct<rs<dose<plan；键盘导航按分组层级 + 可见行步进取向重写（group-rs 收起/展开、Right 到 group-ct、Down×4 到 RTDOSE）。 |

### 本轮关键决策记录（接手勿回退）

1. **分组层级取代平铺树**：取代 P5 决策 1 的平铺顺序（CT→RP→RD→RS）；新顺序 CT→RS→RD→RP（RS 按需求提升至第二），组键 `group-ct`/`group-rs`/`group-rd`/`group-rp`，组节点无对象、不可单独选中；折叠键仍为 `data:<key>`，默认全展开（`display_collapsed` 空集）。
2. **仅 RS 可展开**：`node_expandable` 只对已加载结构容器/已加载 RTSTRUCT 返回 true；RD/RP 选中信息改由右侧计划信息面板显示，避免空展开区与多余箭头；Left 在 RD/RP 行直接上移父级。
3. **Up/Down 按可见行步进**：标准树导航语义，可跨分组边界（分组各仅一个子节点时同级步进无法跨组）；Left/Right 保留收起/展开/升降层级语义。
4. **左树简洁、信息右移**：对象行仅人类可读 label + 加载态（UID/路径隐藏，沿用 P5 决策 2）；选中行关键信息在右侧「计划信息」面板动态显示，只读派生自 `tree_focus` + `objects`，无新增状态、无缓存失效边界变化。
5. **引导线实现**：每层级 `div().w(px(12.)).self_stretch()` 容器居中 1px `bg(rgb(0x2f3d4d))` 竖线；引导线 div 不经 `test_support` 包裹，无需 ID；行 div 仍保留 `.id(row_id)`。

## 工作区重构已做项（2026-12-17，代码 + 测试全绿；2D/DVH/3D/SFRT 工作区 + 布局菜单合并 + 工具栏下移）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/workspace.rs` | ① `WorkspaceTab`：删 `Overview`、增 `Sfrt`；`ALL` = 2D(`workspace-2d`)/DVH(`workspace-dvh`)/3D(`workspace-3d`)/SFRT(`workspace-sfrt`)；持久化键稳定：`structures`/`dose`/`3d` 不变，新增 `sfrt`。② `ViewerLayout`：删 `Image`/`AxialFocus`，增 `ImageStack`（页面 1：横断面 + 矢/冠并排）/`ImageRow`（页面 2：三均分）/`ImageSingle`（页面 3：单窗口平面跳转）。③ `WorkspaceState` 新增 `single_axis` 与 `set_single_axis`（0..2 钳制，重置 maximized/compact_panel）；默认 tab=`Structures`、布局=`ImageStack`。④ `visible_viewers`：ImageStack/ImageRow 三平面全显，ImageSingle 仅显 `single_axis`。 |
| `rust-ui/src/menus.rs` | ① Workspace 子菜单 = 2D/DVH/3D/SFRT。② 「布局」+「剂量布局」合并为单一「布局」子菜单：页面 1/页面 2/页面 3（2D）+ 3D/DVH/影像+DVH + 剂量方向（垂直/水平，仅 DoseDvh 下启用）+ 剂量影像（轴位/三视图）。③ 删 `WorkspaceOverview`/`ViewAxial`，增 `WorkspaceSfrt`/`View2DRow`/`View2DSingle`；菜单索引测试同步更新。 |
| `rust-ui/src/app.rs` | ① `actions!`/`menu_command`：`View2D`→ImageStack、`View2DRow`→ImageRow、`View2DSingle`→ImageSingle。② body 渲染：Sfrt 页签→`sfrt_panel` 占位；maximized 优先于布局；ImageStack/ImageRow 纯 flex（无 ResizableState），ImageSingle→`image_single`（平面跳转按钮 `single-axis-0..2`）。③ 工具栏：cancel→close（关闭患者，id `close`），删 2D/DVH 视图按钮组（toolbar-views），WC/WW 输入 70→52px，整体下移到工作区之后；`workspace-toolbar` 外层 id 保留。④ `viewer_title` 增最大化/还原按钮（`maximize-image-{axis}`/`maximize-wireframe`/`maximize-dvh`），双击标题最大化保留。⑤ 侧栏删「患者」页签栏（数据树完全占据，`sidebar-display` 按钮不再渲染）。 |
| `rust-ui/src/main.rs` | `cmd-4` 快捷键由 `ViewAxial` 改为 `View2DSingle`。 |
| `rust-ui/src/slice_view.rs` | 影像左上角新增 x/y/z 体素坐标 overlay（既有标题下方 14px）。 |
| `rust-ui/src/lang.rs` | 新增 3 条双语文案：最大化/还原/SFRT 占位说明。 |
| `rust-ui/src/app_tests.rs` `sidebar_tests.rs` `slice_update_tests.rs` `settings.rs` | 测试适配（见下决策 5）。 |

### 本轮关键决策记录（接手勿回退）

1. **SFRT 为占位页**：本分支 rust-ui 未集成 SFRT 引擎（`sfrt-core/` 为独立 workspace 且有预存在编译错误）；SFRT 页签仅渲染占位文本 `sfrt-panel`。真正集成时替换 `sfrt_panel()` 即可，页签/菜单/快捷键链路已就位。
2. **quad_* 实体保留为死状态**：`quad_rows`/`quad_top`/`quad_bottom` 仍在 `Desktop`/`new()`/ResetLayout 中，但渲染不再引用（ImageStack/ImageRow 为纯 flex）；不因未使用而回退，若恢复可拖拽四宫格布局可直接复用。
3. **旧布局键回退**：`ViewerLayout::from_key` 对旧 `image`/`axial_focus` 返回 None→回退默认布局；`layout_overview` 行被忽略，`layout_sfrt` 缺失时取默认。旧 settings.conf 可正常读取。
4. **`single_axis` 不持久化**：单窗口平面选择仅为会话状态（不写 settings.conf），避免启动即恢复到非默认平面。
5. **测试适配**：① `sidebar-display` 按钮随「患者」页签栏删除——相关点击改为直接状态断言；② wireframe 最大化测试先切 3D 页签（wireframe 仅在 3D 页渲染），影像最大化回 2D 后切 DVH 验证清理；③ quad 拖拽尺寸断言删除（新布局无 resizable）；④ 全局替换 `Mode::Image`→`ImageStack`、`AxialFocus`→`ImageSingle`、`WorkspaceOverview`→`WorkspaceStructures`、`ViewAxial`→`View2DSingle`；⑤ settings 无效值回退测试改按 `WorkspaceTab::ALL` 定位 Dose 槽位（页签顺序变化使硬编码索引 2 失效）。
6. **页签 id 变更**：`workspace-structures`→`workspace-2d`、`workspace-dose`→`workspace-dvh`、`workspace-overview` 移除、新增 `workspace-sfrt`；测试与菜单按新 id 引用。

## UI 文案与布局优化已做项（2026-12-17，代码 + 测试全绿；工具栏移入页签行、中文化、cm 坐标、模块精简、状态栏精简）

### 修改文件

| 文件 | 改动 |
|---|---|
| `rust-ui/src/app.rs` | ① 工具栏从窗口底部移入页签行空余位置：`workspace-toolbar` 容器（flex_1 + min_w_0 + overflow_x_scroll，test_support 保留）追加在 4 个页签后，包裹 file/tools/window 三组；旧底部包装删除。② `open`/`close` 英文字面量改 `s().text("打开")`/`s().text("关闭")`（元素 id 不变）；侧栏收起按钮「收起侧栏」→「收起」。③ `image_view` 标题：删「轴位 · 已显示」状态文本，改显十字线患者坐标 `轴位 · x:{} y:{} z:{} cm`（`PatientGeometry::from_data` + `voxel_to_patient`，几何不可用时回退平面名）。④ 移除 Structures/Export 模块：删 `structures_section`/`export_section` 与 `RevealModuleStructures`/`RevealModuleExport` action 及监听；`focused_rois` 仅留 Dvh/Spatial；`RoiGroup`/`roi_bounds` import 随之移除（库代码保留）。⑤ 状态栏仅留状态消息 + 任务指示，删 dvh_counts/光标坐标/LPS 焦点三段（`cursor_patient` 机制保留，仅删显示）。⑥ `viewer_title` 最大化按钮加 mouse-down 拦截包装层，避免双击按钮时与标题双击处理器叠加为双重 toggle。 |
| `rust-ui/src/modules.rs` | `Module` 删 `Structures`/`Export` 变体，`ALL` 8→6；`Plan` label「计划信息」→「信息」。 |
| `rust-ui/src/menus.rs` | 模块子菜单删结构/导出项、「计划信息」→「信息」；`MenuState.modules` [bool;8]→[bool;6]；模块菜单测试重新索引。 |
| `rust-ui/src/main.rs` | 删 `cmd-shift-2`(Structures)/`cmd-shift-7`(Export) 键绑定，余下模块 reveal 重编号为 cmd-shift-1..6（Plan/Isodose/Window/Dvh/Wash/Spatial）。 |
| `rust-ui/src/slice_view.rs` | 删 overlay「轴位 · 显示 N → 目标 M · 已显示」状态文本与体素索引文本（cm 坐标移至标题栏，overlay 仅留十字线）。 |
| `rust-ui/src/lang.rs` | 新增 打开/收起/信息 3 条；DVH Statistics、Export CSV + Source 复用既有条目（不重复加键，lang 测试检查键唯一性）。 |
| `rust-ui/src/settings.rs` | 模块持久化测试 `Module::Export` 改 `Module::Wash`（变体已删）。旧 `module_structures`/`module_export` 行成为未知键：保留但忽略。 |
| `rust-ui/src/app_tests.rs` | `typed_roi_explorer_*` 测试删 `roi-assign-targets` 点击与分组断言（分组 UI 随 Structures 模块移除；`roi_explorer` 库与自身测试保留）。 |

### 本轮关键决策记录（接手勿回退）

1. **cm 坐标放标题栏而非 overlay**：gpui-kit `double_click` 测试助手点击元素中心并发 2 对 down/up；标题过短（仅平面名）时中心落在最大化按钮上，按钮 on_click 与标题双击处理器叠加为双重 toggle（净效果为零）致测试失败。cm 坐标入标题（`轴位 · x:{} y:{} z:{} cm`）既满足需求又保证中心落在文本区；overlay 不再重复坐标。
2. **ROI 分组分配 UI 随 Structures 模块移除**：`roi-assign-*` 按钮仅存在于 structures_section；`roi_explorer.group()/assign()` 库代码与测试保留（pub，无告警）。后续如需分组 UI 须放入新模块。
3. **最大化按钮包装层拦截 mouse-down**：双击最大化按钮不再触发标题栏双击处理器（由按钮 on_click 独立处理），避免「up1 toggle + down2 标题 toggle + up2 状态丢失」净效果为零；单击按钮行为不变。
4. **`export()` 机制保留**：仅删 Export 模块 UI；`export`/`export_curves`/`PendingExport`/统计窗导出按钮（`stats-export`，文案经 lang 条目「Export CSV + Source」）全部保留。
5. **cmd-shift 重编号**：模块 reveal 快捷键由 8 个变 6 个连续编号（cmd-shift-1..6）；旧键位（如 cmd-shift-8=Spatial）需重新记忆。
6. **统计窗文案经 lang 本地化**：`DVH Statistics`→「DVH 统计」、`Export CSV + Source`→「导出 CSV 与来源」均复用既有 TEXT 条目，未新增重复键。

## 关键决策（接手前必读）

1. **包名是 `rtview-desktop`**（目录 `rust-ui/`）。AGENTS.md 写的 `cargo test -p rust-ui` 是错的，所有命令用 `-p rtview-desktop --locked`。
2. **gpui-kit 0.7.3 的 `actions!` 宏不支持载荷 action**，故用零字段 action（现 6 个：`RevealModulePlan…RevealModuleSpatial`，Structures/Export 已移除），与现有 MenuCommand 模式一致。
3. **实体不重复渲染**：`InputState`/`SliderState` 实体只能渲染在一处。dose/wash 实体在模块面板（sidebar 的 DoseLevels tab 已删）；WC/WW 输入保留工具栏（模块 window 段只放只读值+预设按钮）；`step_input` 保留 dvh_panel。
4. **模块面板保留旧 ID**：`workspace-inspector`、`inspector-close`、`dose-level-rows`、`isodose-unit`、`color-wash-opacity`、`isodose-relative/absolute`、`dose-0..6`、`dose-all` 等，保证测试兼容。
5. **Focus 联动**：`focused_rois()` 每帧从"展开的模块"派生（折叠即消失），在 wire_view 与 slice_canvas 加粗；`selected_roi` 原有加粗保留，focus 是超集。
6. **持久化格式**：`settings.conf` 增加 `module_<key>=on|off`（现 6 行；旧 `module_structures`/`module_export` 行保留但忽略）+ `modules_open=<逗号键>`；缺失 `module_*` 默认 on，缺失 `modules_open` 默认全展开。
7. **测试确定性**：模块偏好在 `Desktop::new` 取默认值，真实 settings 由 main.rs 注入（测试不读 HOME）。
8. **`test_support()` 要求元素有 ID**：被 `#[cfg(test)] .test_support()` 包裹的容器 div 必须 `.id(...)`，否则渲染时 panic。各 `*_section` 中 isodose/wash 有此包裹，均已确认有 ID。
9. `plot.rs` / `dvh_stats.rs` 数学语义不可动（权威实现）。
10. **面板宽度禁用 resizable 组**：`adjust_to_container_size` 在面板 size 被闩锁后会按比例缩放全组，污染固定宽度（详见「P3 关键决策记录」）。面板宽度目前仅持久化不可拖拽；后续如需拖拽，用专用 drag handle 实现。
11. **树导航键绑定必须用 `Some("rtview-tree")` 上下文**：全局绑定会在输入框聚焦时误触发（方向键/退格也是文本编辑键）；树容器需 `.track_focus(&tree_handle)`，行点击需显式 `window.focus(&tree_handle)`，否则 dispatch path 不含树上下文。
12. **长任务结果落地必须校验数据版本**（P4-2）：Slice/Wash/Curve 结果携带 `content_revision`，`receive()` 入口与当前数据不一致即静默丢弃；新增长任务时结果须携带版本并走同一校验，不得只依赖票据 generation。
13. **多患者状态一致性**（P4-3）：患者条目的增改必须经 `sync_patient_entry`、视图应用必须经 `apply_loaded`；任何直接改 `session`/`data`/`rois` 的代码都会使列表与当前视图失配。切换患者复用 `apply_loaded`（同 store 同结构保留 ROI 显示状态），不得绕过它自行重置。

## 接手指引

```sh
cd <repo-root>
cargo check -p rtview-desktop --locked                     # 当前通过
cargo test -p rtview-desktop --locked 2>&1 | grep -E "test result|FAILED"
# 预期：186 passed; 0 failed; 1 ignored（另 main 二进制 5 passed）
```

**下一步（P0–P5 与性能四批已完成）**：
1. （可选）**性能后续**：compute_slice/扫描并行已由第四批完成；overlay 屏幕空间缓存已由第三批完成；「隐藏视图保留 painted_frames」已评估否决（与退役帧回收不变量冲突，且 `frames[axis]` 隐藏时保留、无收益）。剩余候选（按收益排序）：① 切片预取 N±1（几何缓存已覆盖重访，预取降低首次滑动延迟；注意与 cancel/wash 取消的交互）；② 事件返回/渲染管线（`compute_done_to_commit` p95=161ms、`commit_to_paint` p50=33.7ms 为当前主要延迟源）；③ `uploaded_images` 无容量上限（仅 close/release 时 drain），长会话多帧历史可考虑 LRU 淘汰。
2. （可选）**文件级导入进度**：需 rust-core 解析器插桩（见「P4 关键决策记录」第 3 条）。
3. （可选）**患者列表增强**：拖拽排序、per-patient ROI 显示状态保留（当前切换患者时 ROI 显示状态重置，与跨研究语义一致）。
4. （可选）**ROI 编辑持久化**：当前复制/删除仅内存工作副本，切换 RT 即丢弃；如需落盘需扩展 session 写回 RTSTRUCT（与 SFRT 写回路径合并评估）。

每阶段结束跑 `cargo test -p rtview-desktop --locked` 定向/全量，最后跑 workspace 检查。
