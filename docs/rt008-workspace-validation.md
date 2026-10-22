# RT-008 工作区与 Viewer 工程验收

日期：2026-10-17。范围为 GPUI 工作区组织和 Viewer 呈现；医学数据、计算算法、gRPC/旧 UI 迁移边界保持原有口径。RT-009 的 ROI 搜索/分组/Solo/Locate/患者空间焦点联动不在本项中。

## 完成范围

| 需求 | 实现 | 验证 |
|---|---|---|
| 五工作区 | 概览、结构、剂量与 DVH、3D、数据 | GPUI 真实点击，各 Tab 记住布局 |
| 顶部研究上下文 | 当前研究/计划摘要，长文本截断 | 各尺寸导航入口可达 |
| 上下文侧栏 | 概览保留快捷显示；结构/3D 显示 ROI；剂量显示 RD/ROI/等剂量；数据显示完整 RT 选择 | 对应控件存在/缺席断言，原三列 ROI 显隐仍保留 |
| 复用 Viewer | 三方向切片、原 3D 线框、原 DVH 面板 | 原有切片、单位、统计、CSV、相机与状态回归继续通过 |
| 五种 preset | Quad、轴位聚焦、Dose+DVH、3D、纯 DVH | 布局选择、逐 Tab 恢复 |
| 分割调整 | Quad 行和两行列分割；Dose+DVH 横向/窄屏纵向分割 | 原生鼠标拖动、宽度/高度变化、最小尺寸与恢复 |
| 最大化/恢复 | Viewer 标题双击和恢复按钮 | 各方向切片、3D、DVH 双击，恢复原分割比例 |
| Reset Layout | 清除临时最大化/抽屉，当前 Tab 恢复默认 preset，各分割恢复均分 | 布局和医学数据状态分别断言 |
| 可折叠两侧面板 | sidebar 与默认收起的来源 Inspector；显示计划/来源/剂量解释和已有 ROI 选择 | 开关、跨 Tab、关闭后键盘焦点恢复 |
| 窄屏 | <1180 逻辑 px 为紧凑布局；侧栏/Inspector 临时占用内容区，关闭返回 Viewer；Dose+DVH 上下排列 | 1024×768、800×600，1×/2× 模拟缩放 |
| 工具栏溢出 | 单行横向滚动，避免窄屏换成多行吞没 Viewer | 主布局/面板按钮 bounds 可达性断言 |
| 不重复加载/计算 | 导航、preset、分割、最大化、面板开关均为呈现；不 load/invalidate/cancel，不自动 compute DVH | session/data/frame/prepared series Arc、curve、Store stats、cache bytes、ticket 稳定 |
| 空数据/无 RD | 导航正常，无 RD 不因布局切换触发 DVH | 定向边界测试 |

3D Viewer 大小变化仍需要更新屏幕投影；DVH 绘图区尺寸改变会重建屏幕坐标批次，复用原曲线和 prepared series。这是必要的显示工作，不是医学数据重新加载或 DVH 重新计算。

宽屏的 sidebar/Inspector 偏好和横向分割状态不被紧凑布局覆盖。紧凑侧栏是内容区替换面板，而非覆盖 Viewer 的浮层；没有截图/像素视觉判定。

## 实际验证

- `cargo test -p rtview-desktop --locked -- --test-threads=1`：96 passed、0 failed、1 ignored；main 另有 1 passed。
- `cargo check --workspace --all-targets --locked`：通过。
- `cargo clippy -p rtview-desktop --all-targets --locked`：通过；既有告警保留。
- `workspace_navigation_preserves_data_frames_curves_cache_and_tickets`：原生 Tab/布局/侧栏点击、Quad 与 Dose 分割拖动、双击、Inspector、缓存和 ticket 不变量。
- `workspace_context_and_responsive_layout_matrix`：1440×900、1024×768、800×600 各 1×/2× GPUI 测试平台缩放，检测有效且未越界绘图区、上下文控件、抽屉、快捷键、宽窄往返和原比例恢复。
- `workspace_empty_and_no_dose_layouts_remain_navigable`：空研究及无剂量导航。
- release 真实窗口 synthetic 冒烟：`python3 -I scripts/run_smoke.py --output /tmp/rtview-rt008-final-smoke --repeats 1 --timeout 120` 完成。6 阶段、162 trace events、6 slice requests，三轴各 1 miss + 1 image hit，10 项预期产物。只用合成输入；结果保留在仓库外。该入口验证加载/切片/线框/DVH/统计/CSV/退出，未自动操作所有新工作区功能，不能替代上述 GPUI 交互测试。

## 验收边界

- 1×/2× 为 GPUI 测试平台模拟，不声称真实 Retina 屏幕人工验收；也未验收不同硬件、GPU present、患者数据、临床准确性或患者性能。
- 未做人工像素观感、长患者/ROI 名称的所有极端组合及低于 800×600 的可用性验收。
- 布局持久化到磁盘是后续偏好功能，本次仅在窗口会话内保留。
- RT-008 工程实现完成；上述实机和人工检查作为后续 RT-012 QA 项保留。

## 2026-10-20 UI_optimization 实施验证

本节记录根目录 `UI_optimization.md` 的 P0 / P1 / P2 实施。前文是 2026-10-17 的历史验证，不代表本轮重新执行了完整测试、workspace check 或 clippy；本轮默认布局和重置规则以下述说明为准。

### 实现与失效边界

- `app.rs`：ROI 的影像/3D 显示、`dvh_selected` 下批计算选择、Show DVH、焦点相互独立。只有“计算所选”提交任务，步长 Enter 不提交。空集合不清结果、不取消运行；显式提交冻结 IDs、step 与来源 metadata，计算中选择/Show 改变只影响草稿/显示。
- Show 仅失效绘图成员、呈现坐标和 tracker，不清 curves、metadata、原始统计或 lane 5。来源失效、显式重算及取消/失败仍沿用现有 ticket 和清理机制；不接收过期回调。
- 全 ROI 表以稳定 `RoiId` 查本批曲线，隐藏后保留行和统计；无结果显示 `—`。内嵌表与 `StatsWindow` 共用行构建/渲染，但各窗口保留独立滚动位置。控制列/表头固定，指标区横滚、两侧表体共享纵向偏移。
- 曲线/统计/并排分析模式、曲线或统计独立放大恢复已接通。按分析区实际可用宽度判断窄空间页签回退，不按窗口总宽度猜测。保留原累计/微分、单位、tracker 与图例逻辑；CSV 只包含 Show 开启且已有结果的曲线，计算中不可导出。
- `workspace.rs`：剂量与 DVH 默认上下、轴位、分析并排；影像初始目标约 65%，受影像 90px / 分析区 360px 最小高度约束。保留左右、纯 DVH、轴位/三视图；横向、纵向和分析并排的分隔比例分别在会话中记忆。重置恢复这些默认值，其他分隔仍均分，不改医学数据或选择。三视图复用三个 `image_view`，Viewer 需求同步且不混入 3D。
- 顶部摘要来自当前成功加载的 PLAN / STRUCT / DOSE；缺失计划明确提示，树仍使用原声明引用，不推测关系。ROI 显示列、批量范围、% 的网格最大值基准、透明度 0 的色洗关闭及中英文说明同步更新。
- 绘图仍由 `plot.rs` 的原坐标/最近点实现负责，统计仍经 `curve_stats()` 调用 core `statistics`，保持原始累计 Gy/cm³ 和既有采样覆盖定义。本轮未修改 core、旧 C# UI 或 gRPC；初始工作树已有的其他差异不算本轮交付。

### 本轮实际验证

- `cargo test -p rtview-desktop --lib --locked dvh_`：19 passed、0 failed，包含两项表格/侧栏真实点击、固定表头、双侧纵滚和指标横滚测试。
- `cargo test -p rtview-desktop --lib --locked sidebar_tests`：初轮 5 passed、1 failed（宽窗口无横向溢出）；失败用例调整为窄窗口后已包含在上述 19 项通过结果中，未重复执行完整 sidebar 筛选。
- `cargo test -p rtview-desktop --lib --locked workspace_`：修复过程中 2 passed、1 failed，失败为窄屏曲线高度不足。收紧控件布局后，单独执行 `cargo test -p rtview-desktop --lib --locked workspace_context_and_responsive_layout_matrix`：1 passed、0 failed（170.84s），覆盖 1440×900 / 1024×768 / 800×600、各 1×/2×。两项其他布局用例在上一轮通过，未重跑完整筛选。
- 修复记录：首次定向编译修复 Div/Stateful 回调位置；DVH 回归修复状态栏预填空成员缓存与部分批次导出；布局回归将“显示本批结果”并入模式栏以减少纵向开销、提高分析区最小高度，并将旧单曲线最大化测试明确为曲线模式。横滚测试改为明确有溢出的 1000×700 窗口，不要求足够宽的表格发生横滚。
- 使用 `run` 技能实际执行 `cargo run -p rtview-desktop --locked --features visual-test -- --smoke-dir <仓库外新建空目录>`：dev 构建成功，原生窗口完成 stage 0–5，退出码 0；stage 3–5 为 3 个切片帧、2 条曲线。合成流程包含显式计算、全隐藏后恢复且结果/metadata 不变、全 ROI 统计、DoseDvh 三视图、独立统计窗口、CSV 与退出。
- `visual-test` 在 stage 0/1/3 成功写出截图；所有合成产物留在仓库外，未纳入提交。当前图片网关只返回 base64 文本，缩小预览后仍无法完成目视检查；不声称像素视觉验收通过。`GPU_CAPTURED` 日志仅表示该截图路径完成，不等同于 GPU present 性能结果。
- `git diff --check`：通过；未做全仓格式化。
- 保留既有 `block v0.1.6` future-incompatibility 提示；没有顺手清理依赖告警。

### 本轮未验收

- 未运行完整 workspace 测试、check/clippy、core 数学回归或性能基准；上方 2026-10-17 的完整命令结果不作本轮背书。
- 宽窄屏及 1×/2× 为 GPUI 测试平台模拟；真实硬件缩放、长名称所有极端组合、人工像素观感、低于 800×600、GPU present、患者数据及临床准确性仍未验收。
- 显示树未改关联算法，不额外重跑 `display_tree_`；磁盘布局持久化、多计划比较和增量 DVH 批次仍不在本次范围。
- 本轮未提交或推送 Git，保留任务开始前的未提交改动。

## 2026-10-20 主界面呈现去噪收尾

本次只修改 `app.rs`、`lang.rs`、`sidebar_tests.rs` 及现有计划/验证记录，继续收尾主界面，不改变医学算法、任务/缓存失效、导出范围或旧 UI / gRPC 迁移边界。

- 普通 ROI 主标签去掉常驻的附加 `· #编号`；侧栏、统计表和 DVH 图例/交互标注共享临时展示名称。同名或空白名称才使用编号消歧；同名判断覆盖全部已加载 ROI，不受搜索/分类隐藏影响。原始名称保留，列表/表格 tooltip 仍可查原名、编号及完整结构 UID。
- ROI 页与显示集树统一为选中行才展开颜色/Solo/定位，不移除功能。所有事件仍按完整 `RoiId` 操作，编号精确搜索、显隐、计算草稿及焦点语义不变，导出不使用展示别名。
- 窄分析区仅一套曲线/统计页签；并排布局的窄屏回退仅改 fallback，返回宽屏恢复并排。标题/放大恢复合并，统计口径放入 `Gy / cm³ ⓘ` 提示，导出范围放入导出按钮 tooltip；保留重要空态、批次步长、草稿变化和常驻百分比基准。图例限制 48px 并允许纵滚，避免多 ROI 挤占曲线。

实际验证：

- `cargo test -p rtview-desktop --lib --locked ui_polish_`：3 passed、0 failed。覆盖唯一/同名/空白名称、过滤后稳定消歧、原名与身份不变、两处侧栏仅展开焦点行、窄屏单套页签/放大恢复/宽屏并排往返，以及 800×600 英文曲线边界。
- `cargo test -p rtview-desktop --lib --locked typed_roi_explorer_search_group_solo_and_locate_are_identity_safe`：1 passed、0 failed。现有同名 ROI 的搜索、手工分类、Solo/恢复、定位和身份保护回归通过。
- 使用 `run` 技能路径执行 `cargo run -p rtview-desktop --locked --features visual-test -- --smoke-dir <仓库外新建空目录>`：dev 构建成功；真实原生窗口 stage 0–5 全部完成，stage 3–5 为 3 帧/2 条曲线，退出码 0，stage 0/1/3 截图成功抓取。合成产物留在仓库外。
- 初次编译发现滚动图例的 Div 缺少状态 ID，已补 `dvh-legend` 后完成上述验证。既有 `block v0.1.6` future-incompatibility 提示保留。
- 本次不重跑完整 DVH/sidebar/workspace 测试、core 数学回归、check/clippy 或性能基准；前节结果为前轮记录。图片网关限制未解决，未完成新截图目视检查，不声称人工像素、患者、临床或 GPU present 性能验收通过。
- 未提交或推送 Git，保留既有未提交改动。

## 2026-10-20 原生菜单、ROI 单结构 3D 与 TPS 引用呈现

本轮修改 `app.rs`、`menus.rs`、`display_tree.rs`、`lang.rs`、`app_tests.rs`、`sidebar_tests.rs` 及原计划/本记录；不改 core 选择策略、医学计算、旧 UI / gRPC 迁移边界。

- 工作区与视图/布局快捷按钮迁入原生“视图”菜单，三维适应/重置入口沿用菜单命令；保留影像工具与窗位工具栏、分面就地操作以及现有快捷键。菜单跟踪工作区、布局、面板、最大化和窄屏状态；紧凑宽度下左右排列禁用，命令路由亦防御。
- ROI 页与显示集树仅保留影像显隐、2D Solo/恢复及颜色/定位。分类与祖先批量框也只控制影像，3D / DVH 列及对应 Solo 入口不再出现。分析区 Show 与计算选择独立保留。
- 两个 ROI 入口右键“单独生成 3D”，验证完整身份后进入三维工作区，只显示目标结构，复用按需线框/投影与缓存。加载中或来源过期不执行，不更改影像显隐、DVH 草稿/结果或计算 ticket。
- PLAN 显示真实子剂量数量，PLAN/DOSE 明确类型及已加载状态；树保持声明引用归属，未关联、缺失、歧义对象不隐藏、不猜测。当前成功加载组合与声明不一致/未声明/无法确认时，在上下文及显示集中提示；自动选择与明确不加载的语义保持不变。

实际验证：

- `cargo test -p rtview-desktop --lib --locked sidebar_tests`：10 passed、0 failed。包含两个入口的真实右键菜单点击、只显示目标 3D、影像/DVH/ticket 不变、过期身份与加载防御、ROI 单列及分析区独立 Show、滚动和窄宽回退。
- `cargo test -p rtview-desktop --lib --locked menus::tests`：4 passed、0 failed。覆盖新增子菜单 action、checked、禁用、双语和紧凑宽度。
- `cargo test -p rtview-desktop --lib --locked display_tree`：首次 10 passed、1 failed；9 项树/关系纯测试及事务选择用例通过，失败原因是旧 UI 用例仍点击已移除 `tree-check-ct-1`。适配为影像单列并保留其它通道/身份断言后，单跑 `display_tree_collapse_and_parent_checks_preserve_identity_and_channel_scope`：1 passed、0 failed。
- `cargo test -p rtview-desktop --lib --locked menu_commands_switch_views_and_analysis_roi_visibility`：1 passed、0 failed，视图命令与分析区 Show/批量显隐通过。
- 真实原生应用：`cargo run -p rtview-desktop --locked --features visual-test -- --smoke-dir <仓库外新建空目录>` dev 构建成功，stage 0–5 完成，stage 3–5 为 3 帧/2 条曲线，退出码 0；stage 0/1/3 抓图成功，合成产物留在仓库外。
- `cargo test -p rtview-desktop --lib --locked native_menu_commands_route_to_main_desktop_from_stats_window`：1 passed、0 failed。既有 View3D 与新增 WorkspaceDose / ViewAxial 均从独立统计窗口路由至主窗口，随后关闭患者仍有效。
- `cargo test -p rtview-desktop --lib --locked workspace_navigation_preserves_data_frames_curves_cache_and_tickets`：最终 1 passed、0 failed，覆盖菜单切换工作区/布局、拖动、放大/恢复/重置、面板操作及医学数据/曲线/缓存/ticket 保留。首次因旧用例把窄区“曲线页签”的临时 fallback 当作永久单曲线模式，导致放大后恢复并排时宽度断言失败；将该单曲线放大用例明确设为 Curves 模式后通过，未修改生产窄宽回退逻辑或删除宽度断言。
- 初期并行实现时，引用树定向命令曾被尚未同步的菜单接口编译错误阻断；接口合入后已完成上述实际测试。最终 `git diff --check` 通过。

验证边界：图片网关限制仍未解决，没有完成新截图目视检查；合成冒烟不代替真实右键/原生菜单的全部平台人工验收。未重跑完整 workspace 尺寸矩阵、全 workspace 测试、core 数学、clippy、性能基准或患者/临床验收。既有 `block v0.1.6` future-incompatibility 提示保留；未提交或推送 Git。

## 2026-10-20 患者与显示集合并、Dose 下拉及提示精简

本节替代上一轮的多层显示树和重复 ROI 页设计。修改 `app.rs`、`workspace.rs`、`lang.rs`、两个 UI 测试文件及原计划/本记录；核心引用验证、事务选择与医学算法不变。

- 侧栏只保留“患者”“等剂量”。患者页合并身份摘要与 CT / RS / Plan / Dose 四个扁平区域，不再保留独立“显示集”“患者信息”“ROIs”三套入口。顶部重复上下文栏移除，摘要详情放在 tooltip。
- RS / Plan / Dose 当前对象为下拉控件；Dose 可从多个对象中选择，并保留“自动”和“不加载”。选中标记取成功快照，加载期间禁用，回调验证来源后复用 `select_rt`，失败不提交新快照。所有工作区保留四项摘要和选择，Data 不展开结构列表。
- RS 下只有一份可折叠结构列表，保留影像显隐、all-0 唯一全量批量、搜索/分类、2D Solo/恢复、颜色/定位与右键单结构 3D。统一由 sidebar 纵向滚动，表头随内容滚动，不再制造独立 ROIs 滚动区或重复祖先勾选。
- 去掉正常引用说明、搜索语法、分类/组框范围、右键用法等常驻 text，搜索改为短占位，清除按钮只在有查询时出现；去掉重复无剂量提示和 Enter/应用教程。实际引用异常、失败/空态、百分比基于网格最大值而非处方的医学口径继续保留。

实际验证：

- `cargo test -p rtview-desktop --lib --locked sidebar_tests`：首次 8 passed、2 failed；分别为预期标签“患者”尚未同步，以及长列表下患者内容 flex 压缩导致首行不可见。已统一短标签并给滚动内容 `flex_shrink_0`；后续针对失败用例验证通过，不掩盖长列表布局问题。
- `cargo test -p rtview-desktop --lib --locked sidebar_catalog_and_pending_title_keep_two_distinct_entries_and_arguments`：1 passed、0 failed。
- `cargo test -p rtview-desktop --lib --locked patient_`：9 passed、0 failed。包括上述长结构列表统一滚动、RS 折叠/过滤后全量影像批量与其它通道不变、RS/Plan 下拉拒绝事务、多个 Dose 的真实菜单选择/不加载/自动与成功提交、CT 体素共享，以及相关患者状态/导出回归。
- 新 Dose 用例只使用合成对象及可控 worker，选择原始 Dose 的菜单位置不是第一个真实对象；通过成功 `Loaded` 检查当前 UID/剂量状态与 CT 像素 Arc，不把构造的附加候选视作真实医学输入验收。
- 本轮原生应用合成冒烟与最终差异检查结果在下方补记。

不重跑完整 workspace 尺寸矩阵、全测试、clippy、性能或临床验收；旧 UI / gRPC 保留。未提交或推送 Git，保留原有未提交工作。
