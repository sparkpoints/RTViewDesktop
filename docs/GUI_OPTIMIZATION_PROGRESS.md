# GUI 优化 · 实施进度

> 计划：[`GUI_OPTIMIZATION_PLAN.md`](./GUI_OPTIMIZATION_PLAN.md)（P1 → P3 → P2 → P4）
> 分支：`feat/sfrt`
> 本文档记录各阶段「已做 / 未做 / 当前错误 / 接手指引」，随进度更新。
> 最后更新：2026-12-16

## 总览

| 阶段 | 状态 | 说明 |
|---|---|---|
| P1 右侧动态模块面板 | ✅ 完成（代码 + 测试全绿） | 见下「P1 已做项」 |
| P2 左侧数据树增强 | ✅ 完成（代码 + 测试全绿） | 树模型缓存（引用代计数）、键盘导航、对象详情面板、引用链连带；见下「P2 已做项」 |
| P3 主窗口/面板设置优化 | ✅ 完成（代码 + 测试全绿） | 折叠条、宽度记忆（持久化）、快捷键、WorkspaceState 统一落盘；见下「P3 已做项」 |
| P4 数据管理增强 | ⬜ 未开始 | 导入队列/过期校验/多患者 |

## 当前状态（2026-12-16）

- **编译：通过**，无新增警告。
  `cargo check -p rtview-desktop --locked` → Finished，零警告（仅 `block v0.1.6` 的 future-incompat 提示，与本项目无关）。
- **测试：全绿（179 + 5 通过 / 0 失败 / 1 ignored）**（`cargo test -p rtview-desktop --locked`）。
- **workspace 检查**：`cargo check --workspace --locked` 有**预存在编译错误，全部在 `sfrt-core/`（SFRT 迁移工作流，untracked，非 P1 GUI 改动）**：`contour/mod.rs`、`contour/rings.rs`、`geometry/layers.rs`、`lattice/scp_ac_hcp.rs`、`scart/stv.rs`、`output/rtstruct.rs`（unresolved imports `geometry_to_contours`/`keep_poly`、unstable `more_float_constants`、`usize: Neg` 等）。`rtview-desktop` 不依赖 `sfrt-core`，故 P1 的 `cargo check -p rtview-desktop --locked` 通过。**接手 P1 后续无需处理 sfrt-core；若需 workspace 全绿，属 SFRT 工作流范围。**

### 已解决的预存在失败（非 P1 引入，随本轮一并修掉以满足 P1 全绿验收）

| 测试 | 位置 | 现象 | 根因与处置 |
|---|---|---|---|
| `app::tests::workspace_empty_and_no_dose_layouts_remain_navigable` | `rust-ui/src/app_tests.rs` | `missing ElementId Name("compute")` | 断言 `window.find("compute")`，但 `compute` 元素 ID 在全部源码中**从未定义**（`git log -S'"compute"'` 仅测试引用，`app.rs` 从未有）。初提交起即失败的死断言。改为断言实际存在的 `statistics` 按钮。 |
| `app::tests::workspace_navigation_preserves_data_frames_curves_cache_and_tickets` | `rust-ui/src/app_tests.rs` | 同上 | 同上，改为断言 `statistics`。 |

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

## 关键决策（接手前必读）

1. **包名是 `rtview-desktop`**（目录 `rust-ui/`）。AGENTS.md 写的 `cargo test -p rust-ui` 是错的，所有命令用 `-p rtview-desktop --locked`。
2. **gpui-kit 0.7.3 的 `actions!` 宏不支持载荷 action**，故用 8 个零字段 action（`RevealModulePlan…RevealModuleSpatial`），与现有 MenuCommand 模式一致。
3. **实体不重复渲染**：`InputState`/`SliderState` 实体只能渲染在一处。dose/wash 实体在模块面板（sidebar 的 DoseLevels tab 已删）；WC/WW 输入保留工具栏（模块 window 段只放只读值+预设按钮）；`step_input` 保留 dvh_panel。
4. **模块面板保留旧 ID**：`workspace-inspector`、`inspector-close`、`dose-level-rows`、`isodose-unit`、`color-wash-opacity`、`isodose-relative/absolute`、`dose-0..6`、`dose-all` 等，保证测试兼容。
5. **Focus 联动**：`focused_rois()` 每帧从"展开的模块"派生（折叠即消失），在 wire_view 与 slice_canvas 加粗；`selected_roi` 原有加粗保留，focus 是超集。
6. **持久化格式**：`settings.conf` 增加 `module_<key>=on|off`（8 行）+ `modules_open=<逗号键>`；缺失 `module_*` 默认 on，缺失 `modules_open` 默认全展开。
7. **测试确定性**：模块偏好在 `Desktop::new` 取默认值，真实 settings 由 main.rs 注入（测试不读 HOME）。
8. **`test_support()` 要求元素有 ID**：被 `#[cfg(test)] .test_support()` 包裹的容器 div 必须 `.id(...)`，否则渲染时 panic。8 个 `*_section` 中 isodose/wash 有此包裹，均已确认有 ID。
9. `plot.rs` / `dvh_stats.rs` 数学语义不可动（权威实现）。
10. **面板宽度禁用 resizable 组**：`adjust_to_container_size` 在面板 size 被闩锁后会按比例缩放全组，污染固定宽度（详见「P3 关键决策记录」）。面板宽度目前仅持久化不可拖拽；后续如需拖拽，用专用 drag handle 实现。
11. **树导航键绑定必须用 `Some("rtview-tree")` 上下文**：全局绑定会在输入框聚焦时误触发（方向键/退格也是文本编辑键）；树容器需 `.track_focus(&tree_handle)`，行点击需显式 `window.focus(&tree_handle)`，否则 dispatch path 不含树上下文。

## 接手指引

```sh
cd <repo-root>
cargo check -p rtview-desktop --locked                     # 当前通过
cargo test -p rtview-desktop --locked 2>&1 | grep -E "test result|FAILED"
# 预期：179 passed; 0 failed; 1 ignored（另 main 二进制 5 passed）
```

**下一步（P1、P3、P2 已完成，从 P4 开始）**：
1. **P4** 数据管理增强：导入队列与进度、加载结果过期校验（数据版本比对）；多患者列表独立排期。

每阶段结束跑 `cargo test -p rtview-desktop --locked` 定向/全量，最后跑 workspace 检查。
