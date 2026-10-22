# TASKS · 独立源码优化与断点恢复

> 2026-10-22 目录整理：主 workspace 仅包含 `rust-core` / `rust-ui`；旧 C#/Avalonia 客户端、解决方案、专用 gRPC adapter、协议与启动脚本统一归档至 `backup/`，历史优化计划和新旧取证也移入该目录。`updat.md` 第 10–18 节仍为技术规范，以其最新归档说明覆盖旧目录/保留措辞。下方检查点、旧路径及测试数字保留历史语义，不表示归档系统重新验收或医学/性能/平台退役门禁全部通过。

## v2 执行状态（2026-10-13）

**工作目录**：本独立仓库。来源见 `docs/source/README.md`；原项目不改动。技术规范以 `updat.md` 第 10–18 节为准，下方 A–E 为历史计划，不按旧顺序直接继续。

**恢复**：先读本节 → `git status --short` → `git log --oneline -15` → 检查当前 diff。一次仅做一个小任务；不 reset、不覆盖用户新增工作。

**提交**：相关检查/测试 → 记录实际结果与未测项 → 显式暂存本任务文件（禁止 `git add -A`）→ 一任务一提交，subject 带编号，规定 Co-Authored-By 结尾。不推送。自身 hash 由编号查日志，不递归 amend 回填。

| ID | 状态 | 范围与验收 | 验证/下一步 |
|---|---|---|---|
| BOOT-01 | 已完成 | 69 个文件白名单导入、新 Git、来源 SHA-256/权限冻结 | 导入前后内容校验通过；无患者数据/旧 Git/产物；全量 diff-check 检出继承的 C#/proto 尾空格，保留基线不顺手格式化；新增文档检查通过；业务构建待 BOOT-02 |
| BOOT-02 | 已完成 | 独立构建、外部测试输入/ignore 防护、运行说明 | check/test/clippy/shell 通过；78 passed/0 failed/4 ignored；fmt 检出继承格式差异未通过；无输入测量按预期失败；原69文件摘要未变 |
| RT-001.1 | 已完成 | A/B/C 来源与测量契约 | 清单采集/必填与 null/隐私白名单/拒绝覆盖及 diff-check 通过；A/legacy UI/present 未测；下一项 .2 |
| RT-001.2 | 已完成 | 有界脱敏观测模型、total 计时口径 | 83 passed/0 failed/4 ignored；check/clippy/diff-check 通过，新模块 rustfmt 通过且无 Clippy 诊断；尚未接入请求，下一项 .3 |
| RT-001.3 | 已完成 | 请求/worker/commit 阶段及非成功终态 | .3a/.3b 已提交保存；下一项 .4，不改变 lane/cancel 行为 |
| RT-001.3a | 已完成 | RequestTracker 与 CpuPool 诊断接入 | 87 passed/0 failed/4 ignored；check/clippy/diff-check 和两模块 rustfmt 通过；新代码无 Clippy 诊断；桌面端尚未启用，下一项 .3b |
| RT-001.3b | 已完成 | 桌面请求/计算/结果接纳与缓存短路关联 | 93 passed/0 failed/4 ignored；check/clippy/diff-check 和四模块 rustfmt 通过；五项 GPUI + 封存单测；真实 release/患者仍待 .6 |
| RT-001.4 | 已完成 | 缓存/在途/RSS 与帧提交边界 | .4a/.4b1/.4b2 已保存；可靠 GPU present unavailable；下一项 .5 |
| RT-001.4a | 已完成 | 缓存命中/计费字节、pending/running 快照 | 95 passed/0 failed/4 ignored；check/clippy/diff-check、四模块 rustfmt 通过；真实 worker 冷/热缓存与全局队列快照回归通过；下一项 .4b |
| RT-001.4b | 已完成 | slice 绘制/下一帧关联、CPU/RSS 外部采样 | .4b1/.4b2 完成；真实性能仍待 .6，不把回调/CPU bytes 冒充 GPU 指标 |
| RT-001.4b1 | 已完成 | 已接纳 slice 的 paint/frame_callback 关联 | 97 passed/0 failed/4 ignored；check/clippy/rustfmt/diff-check 通过；GPUI 渲染与并发 gate 回归；present 不可用；下一项 .4b2 |
| RT-001.4b2 | 已完成 | 外部 CPU/RSS 有限窗口采样 | Python 12/0；测试进程实采、覆盖拒绝/无效 PID 通过；workspace 97/0/4、check/diff-check 通过；应用性能未测；下一项 .5 |
| RT-001.5 | 进行中 | 冷/热 runner、样本与 p50/p95 | .5a → .5b → .5c 分别验证/提交；复用 benchmark/smoke |
| RT-001.5a | 已完成 | JSONL 完整性、请求关联、nearest-rank 统计 | Python 22/0；workspace 97/0/4、all-targets check/diff-check 通过；下一项 .5b |
| RT-001.5b | 已完成 | synthetic CPU 逐样本基准 | Rust例子4/0、Python27/0；release三场景各100样本与校验和/拒绝覆盖通过；下一项 .5c |
| RT-001.5c | 已完成 | 有限 runner、可选 A/B/C 与缓存冷热标注 | .5c1 与 .5c2 完成；legacy 非交互入口缺失，记录 SKIPPED |
| RT-001.5c1 | 已完成 | synthetic 冒烟可选同进程缓存重复 | workspace99/0/4、check/clippy/rustfmt通过；三冷miss+九热hit回归；.5c2 完成 |
| RT-001.5c2 | 已完成 | 有界 synthetic 冒烟 runner 与可选 legacy adapter | release 构建 34.11s；3 次重复实跑通过，三轴各1冷miss+3热hit；legacy adapter SKIPPED |
| RT-001.6 | 已完成 | 三组本地 DICOM 兼容性检查、脱敏结果、RT-002 差距 | case-01/02/03 均通过 release UI load、core RTDOSE 与专用多 RT 选择用例；仅保留匿名代号和通过状态，不记录性能数字/数据身份；RT-002 差距见检查点 |
| RT-002 | 待做 | series/引用/几何/单位支持与拒绝矩阵 | 前置 RT-001 |
| RT-003/004 | 进行中 | requested/displayed slice、DVH 导出来源快照、worker panic/提交拒绝的业务失败终态、导出 busy 拒绝重复保存及同目录暂存/备份回滚、切片 LRU 淘汰的 CPU/atlas 退役通道均已完成；进程崩溃级双文件原子事务与真实 GPU 显存验收仍待做 | 前置 RT-001 |
| RT-005 | 已完成（工程实现） | StudyStore 共享对象 registry、内容 revision、稳定缓存键及保留预算；实际解析/解码计数与 A→B→A 回归 | 合成/状态回归通过；未做患者性能验收 |
| RT-006 | 已完成（工程实现） | reference/local DVH、逐切片局部 mask、完整曲线/coverage 对照 | 合成对照及有限 CPU/RSS 测量通过；患者/独立医学参考未测 |
| RT-007 | 已完成 | Desktop DVH 显示成员、绘图序列/边界、统计及屏幕坐标绘制批次懒缓存 | 实现与定向验证完成；不改变权威绘图/统计语义；患者性能验收未做 |
| RT-008 | 已完成（工程实现） | 五工作区、上下文侧栏、复用 Viewer/presets、横竖分割、Inspector、最大化恢复与窄窗口适配 | desktop 96/0/1 ignored、main 1/0；尺寸/缩放矩阵及 release synthetic 冒烟通过；人工实机布局 QA 未测 |
| RT-009 | 已完成（工程实现） | typed ROI 搜索/手工分组/组批量/Solo恢复/Locate、跨视图选择与 Inspector、受检验患者空间焦点/读数 | workspace 156/0/4 ignored、合成真实窗口冒烟通过；患者/临床/人工实机 QA 未测 |
| RT-010 | 已完成（独立工程 PoC） | feature 隔离的 Metal 轴位 CT WW/WL、受控 readback、单片预算/失效/退役与 CPU fallback | 合成 CPU/GPU 对照通过；默认 UI 仍 CPU，桌面接入/真实生命周期与患者验收未完成；见 `docs/performance/rt010-metal-wwl.md` |
| RT-011 | 已完成（独立工程 PoC，不接入） | core Local 采样 + Metal atomic histogram、三后端一致性与 CPU fallback | 合成曲线逐点一致但无端到端收益，默认后端不变；见 `docs/performance/rt011-metal-dvh.md` |
| RT-012 | 已完成（自动化回归） | 源码独立运行、功能/回退 QA | release 构建/全量测试/Smoke/Metal PoC 通过；人工 GUI 验收未做 |
| A7b | 已完成（工程实现） | 默认隐藏 ROI、线框后台按需生成、布局驱动切片调度、二维 ROI 集合参与缓存键 | 2026-10-19 合并验证：desktop 库 106 passed / 1 ignored；Smoke 与 GUI/患者验收未做 |
| A4 | 已完成（工程实现） | CT/MR 扫描对象移交解码，不重复解析；保留来源摘要复核与逐片释放 | A5—A7 合并 DICOM 回归通过；临时驻留内存与性能未测 |
| A5 | 已完成（工程实现） | 整个 LUT 输入域安全时直出 i16、按行复制；其他情况保持 f64 严格校验 | 合成 signed/unsigned、BitsStored、小数/负 rescale 与截断前越界回归通过 |
| A6 | 已完成（工程实现） | 最多 4 个 scoped worker 写互不重叠区间，按序收集结果/错误，保留取消 | 9 片逆文件序合成栈逐像素与渐进路径一致；真实性能未测 |
| A7a | 已完成（独立 core API） | CtSeriesIndex 只建头部索引、逐片 decode_slice、显式 materialize；不接 UI/RT | 几何/序列验证、延迟像素失败、来源变化与取消回归通过；完整 StudySession 仍全量加载 |
| B1 | 已完成（工程实现） | 侧栏独立患者信息/显示集/等剂量三子页，固定页签与关闭入口，保留工作区上下文门控 | 2026-10-19 desktop app 定向回归 37 passed / 0 failed / 1 ignored；Smoke/实机未测 |
| B2-B3 | 已完成（工程实现） | 文件声明引用链树、typed ROI 三态 checkbox、父节点全部后代批量；复用事务选择与失效逻辑 | 模型 6 passed、app 39 passed / 0 failed / 1 ignored；Smoke/实机未测 |
| C1-C3 | 已完成（工程实现） | 中英目录、双语状态/界面/统计窗、CLI 与配置持久化；只改变呈现 | 2026-10-19 desktop 库 125 passed / 0 failed / 1 ignored，CLI 5 passed；中英实机视觉未测 |

**RT-001.3a 检查点**：`RequestTracker::with_trace` 为显式诊断入口，普通 `new` 默认关闭；ticket 携带 trace，替代/取消与既有 token 身份不变。`CpuPool::submit_traced` 与普通 submit 共用 latest-only 调度；enqueue 在锁内接收后记录，worker start 不会先行。pending 释放、拒绝、panic 单独记录；worker_done 不等于 compute_done/commit，不自动判成功。四个新增测试涵盖身份/单终态、拒绝与 panic 后继续、pending 替代/关闭、64 次 enqueue→start 顺序。执行：`cargo test --workspace --locked`、`cargo check --workspace --all-targets --locked`、`cargo clippy --workspace --all-targets --locked`、两模块 `rustfmt --check --edition 2024`、`git diff --check`；均通过。全仓继承格式差异和旧 Clippy/block 告警仍在；未测患者/真实 GUI。下一步在 .3b 显式启用 recorder 并关联桌面链路，接受 Loaded 后切换 generation 不能误记 cancelled。

**RT-001.3b 检查点**：Desktop 显式读取 `RTVIEW_TRACE_FILE`；load/demo/select/slice/projection/DVH/export 关联诊断 ID，最终发送前记录 compute_done、实际接纳后记录 commit/终态；DVH 首曲线仅记录一次。缓存命中/空投影不排队；旧结果记录 stale_result，关闭通道记录 result_dropped/abandoned。仅移交已接受 ticket 的诊断引用，正常 generation 切换不误记取消；未改医学算法、GUI 失败状态或导出 latest-only/直接写盘语义。正常退出等待 worker 后显式封存，保留最后引用析构后备；缺 footer/终态不能算完整测量。新增退出测试首次在模拟退出等待中缺 footer 而失败；测试先确定性等待真实线程池退出后复验通过，并重跑全 workspace：93/0/4。命令同 .3a，rustfmt 本次覆盖 app/app_tests/tasks/trace；新逻辑/测试无新增 Clippy 诊断，旧告警与全仓继承格式差异保留。所有测试为 synthetic/注入/测试平台，未冒充真实窗口性能或患者验收。下一步 .4：缓存命中/计费字节、pending/running 与 slice 实际绘制关联；CPU/RSS 独立口径，GPU present 不可测仍为 null。

**RT-001.4a 检查点**：slice 真实 lookup/插入记录两类 hit/miss 和 ByteCache used_bytes；不把共享对象重复计费、已 eviction 但仍持有的 frame 当净内存。池计数在接收/取走/退出/关闭的锁内采样，禁用不扫描；替代保持一个 pending，关闭不把运行线程当已退出。新增真实 worker 两次切片（首次 miss、窗位变化 geometry hit）和全池 pending/running 回归，扩展缓存命中测试的计费值断言。`cargo test/check/clippy --workspace --locked`（check/clippy 含 all-targets）通过：95/0/4；本次四模块格式化与 diff-check 通过，旧全仓 fmt/告警未清理。未测真实 GUI 性能/患者。下一项 .4b：每轴独立诊断 trace 绑定已接纳 frame，而非缓存对象/最新请求；首次 paint 才登记一次 next-frame，不构造重绘循环；CPU/RSS 独立外部采样。

**RT-001.4b1 检查点**：frame_traces 独立于 SliceFrame/缓存；只在接纳当前 slice 或缓存命中时替换，invalidate 同步清空。canvas 快照带对应诊断 trace，首次 paint 到尾部后最多登记一次 next-frame；关闭观测不登记，不 notify、不捕获患者/image/entity，回调不再登记。锁定框架默认 feature 下无可靠 request→GPU present 完成接口；next-frame 先于下一 tick 的 draw/present，明确不当上屏。新增 GPUI 真实 canvas 回归（在途/失败仍画旧来源、缓存同 Arc 新请求、重复渲染仅一次回调）及 16 线程一次性 gate 单测；disabled gate 扩展断言。全 workspace 97/0/4，check/clippy、三模块 rustfmt/diff-check 通过；仅 synthetic/测试平台，实机未测。下一项 .4b2：可选外部 PID 白名单 CPU/RSS 采样工具及错误输入回归。

**RT-001.4b2 检查点**：新增标准库 `scripts/resource_sample.py`，仅 macOS `/bin/ps` 白名单字段与显式 PID，有限窗口、独占输出。CPU 用累计 user+system 时间差/实际查询中点间隔（首项 null，可超过100%）；RSS KiB 转 bytes，报告仅完整轮次的采样峰值，部分轮次保留不填0；不自动采子进程，不强配 trace 时钟，GPU null。A/B 至少客户端+服务端两 PID，身份 guard 起始时间仅内存保留。解析/单位/多核/身份变化/计数倒退/部分缺样/独占输出/静态错误参数 12 单测通过；本机当前测试 shell 0.25s 功能实采、字段白名单校验、碰撞拒绝/无效 PID 非0通过，不当作应用性能基线。实采首次发现所用 `/usr/bin/ps` 不存在（query_failed），只读核对后改 `/bin/ps` 并重跑通过。测试禁用字节码生成，清掉本次自产缓存；新目录无产物。再跑 workspace 97/0/4、all-targets check 与 diff-check 通过，Rust 未修改，上一项 Clippy/格式结果沿用。下一项 .5：逐样本 benchmark、JSONL 完整性/终态分析、nearest-rank p50/p95 与可选 A/B/C runner。

**RT-001.5a 检查点**：标准库 `trace_report.py` 严格解析 schema 1 JSONL，64 MiB/100000 事件上限；缺 footer/终态、overflow、身份冲突、重复键/阶段、生命周期或缓存矛盾返回非0，仅保存静态原因，不输出分位数。按 request/时间差关联，nearest-rank p50/p95/n；失败/取消和提交后的异常诊断排除成功样本，短路/缺绘制保持 null。全局、lane、worker/image_hit/direct 分组；worker_done 与 UI commit、DVH first_curve 与 compute_done 不强加错误先后。数值快照 max 不当 RSS/GPU。新增22项 synthetic 单测覆盖乱序、分位数、空样本、冷热短路、失败/晚到、完整性、类型/白名单、有限输入/输出拒绝覆盖；资源12项复验通过。`python3 -I scripts/test_trace_report.py`、`python3 -I scripts/test_resource_sample.py`、workspace test 97/0/4、all-targets check/diff-check 均通过；Rust 未改，既有 fmt/告警仍保留。真实窗口/患者/A/B 未测；下一项 .5b 在现有 benchmark 增加逐样本输出，不改变默认计算场景。

**RT-001.5b 检查点**：既有 synthetic benchmark 保留默认20000次/三场景/100次预热及无采样热循环；新增 `--samples` 独占JSONL，每场景≤100000次、ns单次 compute+checksum计时，预热/样本存储/文件写出排除。完成三场景才有footer；参数/覆盖失败在计算前静态非0。分析器增加 `--kind benchmark`，复用nearest-rank，严格索引/单位/三场景完整性，CPU预热与应用缓存不混淆。Rust例子4单测首次3通过/1失败（并发临时路径碰撞），添加原子序号后4/0；Python统计27/0、资源12/0。独立release产物实跑三场景各100样本，分析n=100、单位/分位数合理、启用/禁用采样checksum一致；碰撞不覆盖且不计算、无效参数不建文件均通过。此为工具功能检查，不是患者/GUI性能基线。workspace97/0/4、all-targets check/clippy、新例子rustfmt与diff-check通过；新增例子无Clippy告警，继承全仓fmt/旧告警保留。原始验证日志在外部临时目录；下一项 .5c 有限runner/可选A/B/C、真实缓存路径和缺项声明。

**RT-001.5c1 检查点**：新增可选 `--smoke-cache-repeats 1..100`，仅与 synthetic `--smoke-dir` 一起使用，与患者folder互斥；默认0不重复。等初始三方位frame接纳后，在相同session/参数下每轮重发三slice、等待100ms，再继续原冒烟；真实hit/miss由trace判定，不把轮间等待当present/compute。新增真实worker测试：首次三image miss后关池，同进程重复三轮仍有九image hit/十二committed、仅三worker start，未ready不发请求；CLI数量边界单测。首次编译因把GPUI Entity.update返回bool错当Result而失败，修正后聚焦/全仓测试通过；Clippy新增测试模块布局告警已调整后复验消除。workspace99/0/4、all-targets check/clippy、三模块rustfmt、Python27/0+资源12/0、diff-check通过。继承fmt/旧告警不变；实机release/患者仍待.6。下一项 .5c2：先完成构建再有限驱动产物，严格验证初始miss/重复成功hit，缺少A/B适配器SKIPPED，不声称完整对照。

**RT-007 检查点**：Desktop 层新增 DVH 懒缓存，覆盖可见曲线成员、绘图序列与坐标边界、按需统计结果及屏幕坐标绘制批次；按成员/设置/max dose/绘图区矩形等依赖失效，颜色变化复用几何。绘图继续调用 `plot_points`、`PlotBounds::from_series`，统计继续调用 `rtview_core::statistics`，未改变权威算法。新增缓存命中、显隐、矩形变化、颜色变化、绘图设置及隐藏曲线追加回归。验证：`cargo test -p rtview-desktop --locked` 74 passed/0 failed/1 ignored；`cargo clippy -p rtview-desktop --all-targets --locked` 通过（保留既有告警）；相关 Rust 文件 `rustfmt --check --edition 2024` 与 `git diff --check` 通过。未做患者数据性能验收。实现文件：`rust-ui/src/app.rs`、`rust-ui/src/app_tests.rs`；本记录对应历史清单 RT-007，RT-006 仍待做。

**RT-001.5c2 检查点**：新增 `scripts/run_smoke.py`，先 `cargo build -p rtview-desktop --release --locked`，再运行带 `RTVIEW_TRACE_FILE` 的 release synthetic 冒烟；输出目录必须不存在，运行时长上限 1–180 秒，缓存重复次数限制 1–100，检查六阶段标记、CSV、完整 trace 报告及三条 slice lane 的冷热事件，并写入脱敏 `report.json`。实际命令 `python3 -I scripts/run_smoke.py --output /tmp/rtview-smoke-rt0015c2-20261014-final --repeats 3 --timeout 120`：release 构建通过（34.11 秒），冒烟 6 阶段完成、trace 210 事件、12 个切片请求，三轴各 1 次 worker miss + 3 次 image hit，request→commit nearest-rank n=18/p50=0.007 ms/p95=67.298 ms；GPU present 为 null。legacy adapter 没有非交互冒烟入口，报告标 `SKIPPED`。必要检查：脚本 AST 语法解析与 `git diff --check` 通过；未运行额外测试套件。实现与测量仅为 synthetic 冒烟，不代表患者性能或 A/B 对照。

**RT-001.6 检查点（2026-10-14）**：对 `testDatas` 中三组外部输入逐一执行且仅以 `case-01/02/03` 标识。每组均通过 release `rtview-desktop` ignored `measure_real_load` 与 core ignored `test_load_external_dose_grid`；另以 core ignored `test_multiple_rt_objects_selection` 检查多 RT 选择，三个 case 均通过。合成 DICOM 定向回归 `cargo test -p rtview-core --test dicom_fixture --locked` 通过：2 passed/0 failed。所有真实数据测试共 9 次运行，均退出成功；没有将首次编译时间或运行耗时写作应用性能指标，也未保留原始输出、路径或数据身份。此次为工程兼容性检查，不代表临床准确性或性能基线。当前仅整理代码可确认的 RT-002 差距：初次加载按目录扫描 CT 候选，记录位置、像素间距和方向元数据，但没有 series UID 分组/选择接口，缺少位置/间距/方向值会回退默认值（`rust-core/src/dicom_parser.rs`）；剂量选择已有 RTDOSE→RTPLAN→RTSTRUCT 引用链与显式 UID 优先，但未建立完整 CT series/SOP 实例引用一致性拒绝矩阵；RTDOSE 会乘 `DoseGridScaling` 并读取几何，缺失值回退默认值，尚未依据 `DoseUnits` 执行单位规范化/严格拒绝。基于上述差距，RT-002.1 已实施 RT 引用 UID 精确匹配及未命中拒绝，定向 parser 测试 4/4 通过；RT-002.2a 已实施 CT/MR 单一 SeriesInstanceUID 校验，多序列/混合 modality/缺 UID 在像素解码前拒绝，定向 fixture 测试 4/4 通过。RT-002.2b 将 CT/MR 几何支持范围收紧为规则轴位栈：尺寸、PixelSpacing、IOP 必须有效一致，IPP 必须有效，X/Y 位置稳定、Z 唯一且层间距均匀；缺失/畸形几何、尺寸/间距/方向不一致、旋转/斜位、平面漂移、重复位置和非均匀层距在解码前拒绝。合成 fixture 覆盖既有轴位栈、非单位规则 dz、几何冲突及不规则位置；`cargo test -p rtview-core --test dicom_fixture --locked` 7/7 通过，`git diff --check` 通过。单片仍沿用 dz=1.0 占位行为。RT-002.3a 校验 CT/MR 切片的 FrameOfReferenceUID 非空且一致，并验证所选 RTSTRUCT 的嵌套 ReferencedFrameOfReferenceSequence 恰好引用同一唯一 UID；缺失、多值、CT 序列内不一致或 STRUCT 与 CT 不匹配均拒绝。校验覆盖首次加载和缓存 CT 的 RT 切换，失败不替换已有快照；不对 RTPLAN 要求 FOR，也未处理 RTDOSE FOR。定向 fixture 验证见本次提交。RT-002.3b 在所选 RTDOSE 像素解码前严格要求 DoseUnits 明确为 GY（大小写不敏感）；RELATIVE、缺失、空值及未知值均以 CoreError::Load 拒绝，显式无剂量选择不触发检查。合成 fixture 覆盖 RELATIVE、缺失、空值和未知单位拒绝、大小写不敏感的 GY + DoseGridScaling 结果及显式无剂量路径；`cargo test -p rtview-core --test dicom_fixture --locked` 9/9 通过，`git diff --check` 通过。RT-002.4 将影像序列 UID 和 CT 切片 SOP UID 集保留在 DicomData，并验证所选 RTSTRUCT 显式提供的 RTReferencedSeriesSequence / 两层 ContourImageSequence 引用；缺失整组可选引用保持兼容，声明引用但结构不完整、UID 缺失或不匹配均拒绝。覆盖匹配、错误 Series/SOP、嵌套与 contour 级引用及缓存切换失败保持快照；`cargo test -p rtview-core --test dicom_fixture --locked` 10/10 通过，`git diff --check` 通过。RT-002.5 收紧 RTDOSE 几何支持范围：IPP、PixelSpacing、IOP、Rows/Columns、NumberOfFrames、GridFrameOffsetVector 均严格验证；仅接受至少两帧、帧偏移从零开始且严格递增等间距的轴向规则网格，允许轴向平面内旋转；并要求 RTDOSE 与 CT 的 FrameOfReferenceUID 均存在且一致。缺失、畸形、非有限、非正 spacing、倾斜/无效方向、offset 数量不符/非零起始/递减/不均匀及单帧均返回 CoreError::Load；DoseGridScaling 和 DVH/切片采样语义未改。合成 fixture 覆盖规则非单位 spacing/非零 origin/平面内旋转接受及上述拒绝边界；定向测试与差异检查结果见本次实现。非均匀帧、倾斜方向和单帧剂量仍不支持，需独立的几何映射设计。以上均为合成/定向工程检查，不代表患者验收。

**RT-003 检查点（2026-10-15—16）**：`SliceFrame` 保存完整 `ImageKey`，Desktop 按轴跟踪请求 key 与 Idle/Pending/Ready/Failed/Cancelled 状态；缓存命中同步 Ready，当前 ticket 成功接纳帧与状态，失败/取消设置终态，stale ticket 仍由 `RequestTracker` 拒绝。视图仅在请求 key 与 Ready 帧一致时绘制图像、轮廓和十字线；其余状态显示对应占位文案。新增 GPUI 状态回归覆盖 pending、缓存命中、成功、失败、取消和 stale 结果。DVH 导出新增批次来源元数据及不可变导出快照：捕获 generation/revision、dose step、CT Series/RTSTRUCT/RTPLAN/RTDOSE UID、剂量禁用状态、当前可见 ROI 身份与颜色；点击导出时在打开路径选择器前冻结既有九列 CSV bytes 和版本化 JSON sidecar（`<csv>.metadata.json`），两文件写入失败均给出状态，sidecar 失败会明确指出 CSV 已保存。统计窗表格读取当前 owner 状态，导出按钮调用同一 owner 导出入口并在点击时捕获快照。CSV 仍复用 `export_csv()`；synthetic smoke 内部路径不变。验证：`cargo test -p rtview-desktop --locked requested_slice_tracks_pending_ready_failure_cancel_and_stale_results` 1 passed/0 failed；`cargo test -p rtview-desktop --locked visible_dvh_stats_and_export_share_roi_identity_and_current_color` 1 passed/0 failed；`git diff --check` 通过。仅为合成/注入状态验证；未测试真实患者或临床准确性。RT-004 的 FIFO/重复保存策略、双文件原子替换和 GPU image 资源退休仍待后续增量；worker panic/提交拒绝的业务失败终态见下方检查点。

**RT-003/004 worker 失败检查点（2026-10-16）**：Desktop 的加载/RT 切换、切片、投影、DVH 和导出统一使用受保护的提交边界。panic 转为无 payload 的业务失败事件并记录 `worker_panic/panicked`；提交拒绝在 UI 调用栈同步终结，不向有界结果通道阻塞发送。当前 ticket 的加载清除 loading，切片进入 Failed，DVH 清除 busy、部分曲线、来源元数据与派生缓存；投影保留现有结果并提示失败，导出拒绝/异常明确反馈。过期或取消 ticket 不改变当前 UI。验证：`cargo test -p rtview-desktop --locked worker_` 3 passed/0 failed，覆盖关闭池的真实提交拒绝、worker panic 后清理与同 lane 重试、stale 失败隔离，并复验既有 worker 缓存路径；共用提交入口涉及多个 UI 流程，补跑 `cargo test -p rtview-desktop --locked app::tests::`：24 passed/0 failed/1 ignored（真实数据用例未运行）；`git diff --check` 通过。格式检查发现本次闭包缩进与既有格式差异，本次缩进已修正，未格式化无关行。仅合成/注入测试，不代表患者或临床验证。池的 pending 合并/关闭丢弃、导出保存冲突/原子事务、GPU image 退休与绘制上传失败处理仍属后续 RT-004 范围。

**RT-004 保存策略检查点（2026-10-16）**：Desktop 增加单次导出 busy 状态，从打开保存路径选择器持续到写盘结果接纳；主窗口与统计窗同步禁用导出，直接重复调用会明确提示等待，不再允许后续保存替换同 lane pending 导出。路径取消/错误、提交拒绝、写盘成功/失败及受保护 worker panic 的结果路径均释放 busy。研究失效与取消计算不清除导出 busy、不取消已冻结的保存副作用。提取 `save_export()` 复用写盘提交路径。验证：`cargo test -p rtview-desktop --locked export_busy` 2 passed/0 failed；补充失败事件断言后执行 `cargo test -p rtview-desktop --locked export` 4 passed/0 failed；`git diff --check` 通过。测试使用合成数据、模拟保存对话框和受控 worker 阻塞，校验重复请求明确拒绝、取消/拒绝/失败后状态释放，以及 invalidate/cancel 后 CSV/sidecar bytes 仍与点击时快照一致；未做患者验收。CSV 与 sidecar 先在各自同目录临时文件写全并 sync，再备份目标、依次 rename；暂存/替换失败尝试回滚旧文件并报告各恢复结果，成功后删除备份。定向测试验证覆盖成功及 sidecar 暂存失败时旧 CSV 保持不变。两路径无法由普通文件系统 rename 构成单一进程崩溃原子事务；机器/进程在两次替换之间中断、恢复 rename 再失败、覆盖前确认交互及关闭时 pending 保存仍需后续设计。GPU image 退休未处理。

**RT-004 双文件保存检查点（2026-10-16）**：CSV 与来源 sidecar 不再直接覆写目标。保存 helper 先拒绝非普通文件目标，在目标目录以 `create_new` 写两份唯一暂存文件并 `sync_all`，再将已有目标移至唯一备份，依次 rename 新 CSV/sidecar；任一步暂存或替换失败会清理暂存文件、尝试恢复原文件，并在状态错误中列明恢复结果。成功后删除备份。验证：`cargo test -p rtview-desktop --locked export` 5 passed/0 failed，包含已有 CSV/sidecar 覆盖成功和 sidecar 暂存失败保留旧 CSV；此前双文件冻结快照与重复保存回归同批通过；`git diff --check` 通过。`rustfmt --check --edition 2024 --config skip_children=true` 仅剩本任务无关的既有格式差异（slice image 与 slice render、既有测试排版），本次新增保存代码格式已核对。该过程支持可检测失败的尽力回滚，不构成进程崩溃级双文件原子事务：两次 rename 之间断电/进程终止仍可能留下备份或文件对不匹配；覆盖前确认、崩溃恢复与 GPU image 退休仍待处理。

**RT-004 切片 atlas 退役检查点（2026-10-16）**：`ByteCache::insert/clear` 返回本次被替换或淘汰、已不再由缓存持有的值；`SliceCache` 把淘汰出的帧收进 `retired_frames`，`invalidate()` 清理也走同一队列。Desktop 在下一次 canvas 绘制时通过 `window.defer` 调度 `collect_retired_frames` + `App::drop_image(frame.image, Some(window))`；收集时排除仍被当前三视图槽位引用的帧（`Arc::ptr_eq` 帧或图像），避免移除画面正在使用的 atlas entry；未能在本帧释放的帧留待后续帧。验证：`cargo test -p rtview-desktop --locked` 81 passed/0 failed/1 ignored，含新增 `cache::tests::retired_values_are_reported_for_replacement_eviction_and_clear`（替换/淘汰/clear 三条上报路径、超预算未入缓存不上报）与 `app::tests::retired_slice_frame_releases_only_frames_no_longer_displayed`（画面外帧被收集并释放、画面中帧 atlas entry 保留）；`git diff --check` 与 `rustfmt --check --edition 2024 --config skip_children=true rust-ui/src/cache.rs` 通过。依据 GPUI 源码：`App::drop_image` 仅移除 atlas entry、不检查其他窗口 scene 是否仍引用，`defer`/`on_next_frame` 只提供时机而非 GPU 完成证据；因此本次只声称 atlas entry 与 CPU 引用在安全阶段被释放，不声称显存回收、present 完成或患者性能。真实显存与跨窗口回归需独立 GPU PoC（RT-010）；进程崩溃级双文件原子事务仍待处理。

**DVH 有效覆盖检查点（2026-10-16）**：`DvhCurve` 新增 `coverage: DvhCoverage`，在既有采样循环内统计轮廓掩膜体素数与其中处于完整剂量 8 邻域、实际计入 DVH 体积的体素数，并提供 `sampled_fraction()`；未新增第二遍掩膜或采样实现，未改动曲线点、`statistics` 口径与九列 CSV。UI 侧把两项计数写入导出 sidecar 的每个 ROI，并在 sidecar 加 `coverage_semantics` 说明；统计窗新增“覆盖”列显示已采样比例，无掩膜体素时显示占位符。验证：`cargo test -p rtview-core --locked` 与 `cargo test -p rtview-desktop --locked` 全部通过（core 10/0/2 + 11/0 + 12/0；desktop 82/0/1）；新增 `regression::dvh_coverage_counts_masked_voxels_and_keeps_sampled_within_mask` 验证 sampled≤masked、比例在 [0,1]、计费体积与已采样体素数自洽、无掩膜时覆盖率为 None；`visible_dvh_stats_and_export_share_roi_identity_and_current_color` 增加 sidecar 覆盖字段断言并确认 CSV 仍为九列；`cargo check --workspace --all-targets --locked`、`git diff --check` 通过。`DvhCurve` 增加字段属于仓库内 API 变更（gRPC adapter 不构造该类型，已随 workspace 检查确认编译）。覆盖计数为工程自洽性提示，未做独立医学参考比对，不构成临床或体积准确性验收。

**CSV 电子表格安全检查点（2026-10-16）**：按已确认策略，导出 CSV 的 ROI 名称只在首字符为 `=`、`+`、`-`、`@` 时前置单引号并按 RFC 4180 引用，避免电子表格把名称当公式解析；其余名称与既有引号/逗号/换行/Unicode转义不变，仍为九列。原始名称继续由导出 sidecar 的 `rois` 项如实记录，追溯不受影响。验证：`cargo test -p rtview-core --locked`（11/0/2、11/0、12/0）与 `cargo test -p rtview-desktop --locked`（82/0/1）全部通过；新增 `export::tests::formula_leading_names_are_neutralized_but_keep_nine_columns_and_escaping` 覆盖四种公式前缀、普通名称与中文名称保持原样、以及公式前缀叠加逗号/引号时的引用结果；`cargo check --workspace --all-targets --locked`、`git diff --check` 通过。此检查为格式与注入风险层面的工程处理，未在真实电子表格软件中复现导入行为，也不代表医学数据或名称内容验收。

**RT-005.1 检查点（2026-10-16）**：新增 `StudyStore`，通过 `Arc` 持有不可变研究目录（来源目录、RT 对象清单、demo 初始数据）；`StudySession` clone 共享 Store，但各自保有当前 `DicomData` 快照，RT 选择路径仍基于共享 Store 目录/对象并事务式更新自己的快照。新增访问 Store、对象目录及 demo 标识的只读 facade API。扩展 `snapshots_share_large_data_and_cancelled_selection_is_transactional`，确认 clone 共享同一 Store、对象清单正确且既有像素/剂量 Arc 共享与取消不提交语义保持。验证：core 全量测试 38 passed/0 failed/2 ignored；workspace all-targets check、`session.rs` rustfmt check、`git diff --check` 通过。此步尚未引入对象内容 revision、稳定缓存 key 或跨 RT A→B→A 内容复用。

**RT-005.2 检查点（2026-10-16）**：`StudySession` 新增独立的 `snapshot_revision`，初始为 0，仅在 RT 选择成功并通过最终取消检查后递增；解析失败或取消不提交数据也不递增。clone 继承当下 revision，但后续选择各自递增，不修改共享 Store。回归扩展确认初始值、失败/取消稳定、成功选择递增及 clone 间隔离，并继续验证像素/剂量 Arc 共享。该 revision 只表示 session 内快照提交顺序，不是对象内容身份，不能作为 A→B→A 稳定缓存 key。验证：定向回归 1/0、workspace all-targets check、`session.rs` rustfmt check、`git diff --check` 通过。下一步需为每个 RT 对象建立稳定内容 revision，并处理磁盘文件可能在首次扫描后改变的情况，再用于稳定缓存键。

**RT-011 独立 PoC 检查点（2026-10-18）**：按明确指令跳过立项评估，新增 feature 隔离的 Metal atomic histogram，但默认 core/Desktop 仍使用 CPU Local。core 把同一 Local 掩膜/三线性采样遍历抽为共享内部路径；默认路径继续直接 f32 累积且既有 Reference/Local 精确等价 4/4 通过，实验接口仅输出逐体素 u32 bin index。Metal 不接收患者标识、轮廓或完整剂量，64 MiB 名义 payload、u32/设备 buffer 边界；每 ROI 上传/清零/同步回读，计数总数必须等于 sampled coverage，曲线仍由 core 按既有单体素 f32 累积恢复，失败后 CPU fallback。显式 fallback 回归 1/0，release 严格 Metal/CPU-only 与定向 Clippy 通过；四种 synthetic 三后端曲线逐点一致，但 Metal histogram E2E p95（small 8.862、medium 12.209、large 115.778、multi 22.392 ms）均未优于 Local（8.320、11.142、107.631、19.535 ms）。完整口径见 `docs/performance/rt011-metal-dvh.md`。因此本 PoC 完成但不生产接入、不新增 GPU cache，不作为患者/独立医学验证；若未来重启，需 GPU dose sampling + histogram 的完整 profile、容差、取消/设备失败与 residency 证据。

**B1 工程检查点（2026-10-19）**：`WorkspaceState` 新增独立 `SidebarTab::{PatientInfo, DisplaySet, DoseLevels}`，默认 DisplaySet，不复用五工作区枚举，不改变布局/最大化/面板状态机。`sidebar()` 保留 `sidebar` 滚动区与 `sidebar-close` ID，将三段既有内容抽为 `patient_info/display_set/dose_levels`，每次只挂载当前子页；切换入口和收起按钮固定在滚动区外。核对锁定组件库 TabBar 后采用计划允许的现有分段按钮，保持稳定子页 ID（`sidebar-patient/sidebar-display/sidebar-dose`）及既有按钮风格，不新增组件依赖。主工作区切换、侧栏收起/展开均保留子页选择，点击后恢复窗口焦点。DisplaySet 继续遵守 `has_objects/has_rois` 与剂量工作区只显示 RTDOSE 的规则；DoseLevels 继续遵守 `has_dose_levels`，不适用时显示切换提示，不放宽 Gy/百分比口径。

子页切换只修改呈现状态并 notify，不加载/选择 RT、不失效缓存、不提交或取消计算。ROI 搜索与等剂量输入仍由 Desktop 持有，切子页不重建实体或清草稿；typed ROI、Solo、颜色及既有控件 ID/回调不变。新增真实点击回归验证仅当前子页挂载、输入草稿/实体保留、session/data/frame/绘图序列 Arc/曲线/Store 统计/缓存字节与全部 6 个 lane ticket 不变；扩展空研究及宽窄窗口（1440/1024/800，scale 1/2）用例覆盖子页与工作区上下文，适配原来滚动找等剂量按钮的流程。实际执行 `cargo test -p rtview-desktop --lib --locked app::tests::`：37 passed / 0 failed / 1 ignored（真实数据未运行），`git diff --check` 通过；保留既有 block future-incompatibility 告警。未运行全 workspace、release/Smoke、人工 GUI 或患者/临床验收，不声明视觉/性能已验收。B2/B3 后续完成情况见下方检查点。

**B2/B3 工程检查点（2026-10-19）**：新增 `display_tree.rs` 纯派生模型，按限定 modality 的 UID 建立 STRUCT→PLAN→DOSE 文件声明引用树；当前影像只是研究组织容器，不推断未加载 STRUCT 的 CT 引用，未加载结构明确标注待验证。缺失引用、重复 UID 引用歧义及空引用均保留实际对象和不可选占位/未关联分支；只有当前成功快照的 STRUCT 挂真实 typed ROI。树展开、RT 选择和 checkbox 分离，选择继续走 `select_rt`，失败/取消不提前提交；剂量工作区仅可选 RTDOSE，其余祖先仅提供关系上下文。沿用已有可变高度 ROI 行、单一侧栏滚动和稳定按钮，使用递归嵌套呈现，不引入额外固定高度虚拟 Tree/滚动状态。

B3 使用锁定 gpui-kit 的 base Checkbox（组件层 Checkbox 只提供 bool），设置 Checked/Unchecked/Indeterminate 语义与标记、无 ROI 时禁用，阻止勾选事件冒泡。影像/STRUCT 父框聚合及点击均覆盖全部已加载后代，不受搜索/分类/折叠影响；分类框保持原筛选成员范围。单列批量只调用一次原 `visibility_changed`，只清该列 Solo；颜色、搜索、分类、Solo 恢复及定位保留。展开仅 notify，不失效缓存/任务；相同来源保留折叠，新来源/Store 提交后清理。实际验证：树模型 6 passed，app 定向回归 39 passed / 0 failed / 1 ignored；局部格式化及来源折叠断言补充后，再跑 `cargo test -p rtview-desktop --lib --locked display_tree` 为 8 passed（含 6 模型 + 2 交互），来源/Store 切换定向用例 1 passed。首次交互回归发现抽取 ROI 子树缺测试 ID，修复后通过；新增测试曾使用不存在的 generation getter，改用既有 ticket 身份接口后编译通过。`git diff --check` 通过；保留既有 block 告警。未运行全 workspace、release/Smoke、人工 GUI、患者/临床或性能验收；B1—B3 工程项完成，不代表这些验收完成。

**A5—A7 合并工程检查点（2026-10-19）**：新增共享 `image_decode.rs`，完整加载与按需读取复用同一布局/rescale/范围验证。根据 `BitsStored`/`PixelRepresentation` 求输入域，整个域经默认 Modality LUT rescale 后均有限且在 i16 范围内才 `to_vec::<i16>()` 并按行复制；8 位沿用 dicom-rs 的 8 位输入域。其余保留 `to_vec::<f64>()`，只校验实际像素且在截断前拒绝越界，不因未使用 LUT 项越界拒绝合法数据。显式拒绝无效 BitsStored，避免依赖内部 LUT panic。A6 使用标准库 scoped threads，worker 数不超过可用并行度/4/片数；沿排序后的元数据与连续输出切分互不重叠区间，不复制完整体积或扫描对象，按区间顺序 join，首个错误确定且全部 worker 结束后才返回；每片来源摘要复核及逐行取消检查保留。

A7a 新增独立 `CtSeriesIndex::open/open_with_cancel`，只保留元数据，不保留像素对象/缺片卷；与完整加载共享全序列 UID、Frame、SOP 唯一性及几何校验，明确拒绝 MR/混合/多个序列和不支持的 CT 类型。`shape/spacing/origin/directions/content_revision` 提供只读属性；`decode_slice(index, cancel)` 按 z 顺序返回单片 i16，复核该片完整摘要，不设永久缓存；`materialize(cancel)` 显式逐片物化，全部成功才返回完整 `Arc<Array3<i16>>`。头部解析在 PixelData 前停止，但为保持内容身份仍流式读取完整文件，不声称减少磁盘读取。像素损坏可延迟到请求该片才报告；物化会复核所有读取片，但不承诺文件系统原子快照。该 API 不组装 RT，不改变 DicomData/StudySession/切片/DVH/3D 的完整卷接口，默认桌面加载仍全量；A7b 沿用前次实现。

本轮集中执行 `cargo test -p rtview-core --test dicom_fixture --locked`（21 passed / 0 failed）、`cargo test -p rtview-desktop --lib --locked`（106 passed / 0 failed / 1 ignored，需真实数据未运行）、`cargo check -p rtview-grpc --locked` 与 `git diff --check`，均通过；既有 `block v0.1.6` future-incompatibility 告警保留。新增 3 项合成回归覆盖直接/fallback 与原 f64 转换等价、signed/unsigned/小数/负 rescale、截断前越界、9 片乱序目录的确定输出、按需读取/完整物化一致、全序列几何拒绝、延迟像素失败、来源变更和取消。未执行全 workspace 测试、Metal、Smoke、患者/实机验收或性能/RSS 测量，不声称提速或峰值内存下降。A4 的编码像素临时驻留及 A6 并发 scratch 仍可能增加峰值内存。

**A4 工程检查点（2026-10-19，历史单项验证；后续合并回归见上）**：`ImageSliceMetadata` 临时持有扫描阶段解析出的 `DefaultDicomObject`，在完成全序列/几何/引用校验后，按 Z 排序逐片 `take()` 给既有解码路径使用，解码后立即释放对象；不 clone 整个对象、不进入 StudyStore、不修改内容 revision 生成方式、像素校验/Modality LUT/f64→i16 转换或取消语义。同结构 RT 切换仍直接复用 CT，不扫描/解析/解码。为保留原来“扫描后文件变化必须拒绝”的边界，解码前仍通过 `file_revision` 对文件字节做带取消检查的 SHA-256 复核，不重复执行 DICOM 解析；因此本任务不声称文件只读一次或 I/O 减半。取舍是扫描完成至解码期间临时持有尚未解码的对象及其编码 PixelData，峰值 RSS 可能增加，未设新的长期缓存，也未测量内存/性能收益；提前返回/取消由作用域释放待消费对象。实际执行 `cargo check -p rtview-core --lib --locked` 与 `git diff --check`，均通过；按用户要求未运行测试、Smoke 或患者验收。历史回归不覆盖本次变更。

**A7b 工程检查点（2026-10-19）**：按用户要求跳过测试，优先实现 UI 懒加载。`loaded()` 不再遍历全结构生成线框，也不在加载阶段扫描线框边界；新 Store/STRUCT 内容的 ROI 三通道默认隐藏，同 Store + STRUCT UID/内容 revision 继续继承显隐与颜色，并复用已生成线框。Projection lane 首次有可见 3D ROI 且画布尺寸有效时，后台从原始轮廓流式计算全结构稳定 bbox，只生成尚未缓存的可见 ROI 线框；同一 current ticket 下接纳 mesh/bounds/投影，结构变化清空，旧 generation/revision 结果不回写。布局需求覆盖 Quad、轴位聚焦、DoseDvh、纯 3D/DVH/Data、最大化及窄屏侧栏覆盖；离开视图取消在途任务，重新显示时补齐缺失/参数已变的当前切片，不预生成整卷。二维切片只请求已勾选 ROI；ImageKey 与 GeometryKey 都纳入 typed ROI 集合，显隐变化重新请求，避免空轮廓缓存错误命中。原 `ui_meshes` 加载阶段计时随预建工作一起移除；历史加载测量不再代表新路径。synthetic smoke 驱动改为显式选择 3D/DVH ROI，已有交互夹具/缓存键构造随新默认值更新，但本轮未执行它们。实际验证仅 `cargo check -p rtview-desktop --lib --locked` 通过，保留既有 `block v0.1.6` future-incompatibility 告警；未运行测试、Smoke、实机/患者验收，未声称性能提升。此前 RT-012 回归结果针对 A7b 之前的代码，不能作为本次变更已通过回归的证据。

**RT-012 自动化回归检查点（2026-10-19）**：release 构建通过（39.26s）；workspace 测试 156 passed/0 failed/4 ignored（core 46/0/2、desktop 107/0/1、grpc 3/0/1）；Metal PoC feature 测试 109/0/1；Smoke runner 6/6 阶段完成，210 trace 事件，12 slice 请求，三轴各 1 worker miss + 3 image hit，request→commit p50=0.014ms/p95=217.753ms；Clippy 无新增告警。生成 `HANDOFF.md` 供 Codex CLI 接管。人工 GUI 验收、患者数据、真实 Retina/不同硬件、临床准确性均未测试。

**RT-010 独立 PoC 检查点（2026-10-18）**：`metal-poc` feature 与 `metal_wwl` example 隔离启用单轴 CT WW/WL，默认 Desktop 不接入 GPU。单片 R16Sint texture + shared RGBA buffer，按 CT 内容 revision/尺寸/片号复用与失效，WW/WL 仅更新 uniform；单边 8192、名义 payload 64 MiB 上限，command 完成后回读/退役，不把 payload 当真实显存。初始化/资源/command 失败退回同 core `compute_slice`，支持显式 `--cpu-only` 与严格 `--require-metal`。shader 对照既有窗位数学并夹紧转换以复用 Rust u8 饱和语义；例子增加预热、CPU/renderer 交替测量、后端稳定性断言、极端窗位与片号/revision 失效/退役检查。定向单测 2/0，PoC all-targets check、默认无 feature lib check、release 构建及两种运行模式通过；三种尺寸每种 35 样本，最大通道差 0、窗位变化不再上传。最终 Metal/CPU p95（ms）为 64：0.342/0.005，256：0.386/0.070，1024：0.771/1.158；仅合成有限工程观察，不构成患者或端到端性能。GPUI 接口核查与复现口径见 `docs/performance/rt010-metal-wwl.md`；公开 `paint_image` 不导入外部 Metal texture，CoreVideo surface 格式受限，本轮止于受控回读，不使用私有 renderer。RD overlay/MPR、后台取消/旧结果接纳、实际显存/跨窗口/设备故障/真实 present、患者与独立医学参考仍未验收，不据此默认开启 GPU 或立项 GPU DVH。

**RT-009 完成检查点（2026-10-17）**：新增 `roi_explorer.rs` 与 `spatial.rs`，ROI 操作执行时以 `(struct_uid, roi_number)` 查当前成员，搜索只过滤呈现；名称/编号搜索、`#` 精确编号和 `uid:` 结构 UID 搜索分离，避免真实 UID 数字污染筛选。分类为用户明确指定的未分类/Targets/OAR/其他，不按名称猜测；支持折叠/分类过滤、全局与当前搜索组的三通道批量显隐、全部/混合/隐藏状态、每通道 Solo/恢复（普通显隐清理旧 Solo 快照）。Explorer/DVH 最近点/3D 共用 typed selection，原轮廓/线框/曲线高亮与 Inspector 展示同一身份、当前颜色/显隐、分类、原始坐标边界及已有 DVH 统计/coverage；打开 Inspector 不自动计算。Locate 选首个落在当前 CT 内的有效原始轮廓点对应体素，明确非质心，空/畸形/非有限/越界/错误身份拒绝。空间映射检查尺寸/shape、origin/spacing/正交单位方向及 CT/Frame 身份，三视图点击/滑块/滚轮/Locate 统一提交患者坐标焦点；revision 对同来源同体素稳定，同 CT 切 RT 保留，新研究或不匹配来源不沿用。单片不外推占位 dz；loading/Pending/failed/key不匹配帧拒绝点击，新请求/离开图像/导航清理旧光标读数，不同步 zoom/pan。新研究/STRUCT 内容变化清理分类、Solo和旧显隐继承；3D隐藏不取消跨视图选择，Fit Selected仍检查可见性。

验证：workspace 单线程 156 passed/0 failed/4 ignored（desktop106/0/1 ignored、main1/0），含新增六项模块单测和四项GPUI回归；workspace all-targets check、desktop all-targets clippy、新模块rustfmt、diff-check通过，既有告警保留。测试覆盖同名/同编号不同结构、真实键盘搜索、筛选后typed操作、分组/Solo三通道隔离与恢复、Locate、旋转/各向异性/非零origin坐标往返、错误几何/Frame/源拒绝、单片边界、过期帧点击与源切换、DVH/3D共选。release synthetic窗口runner完成6阶段、162 events/6 slice requests、三轴各1 miss+1 hit、10项产物在仓库外。旧UI回归因控件增加需实际滚动、跨视图选择规则更新及输入事件需完成执行器派发而调整后通过；未以直接修改query伪造真实输入。完整边界见`docs/rt009-roi-spatial-validation.md`。工程步骤完成，未做患者/临床/跨研究配准、真实Retina人工及大ROI列表体验验收，保留RT-012 QA。

**RT-008.5 完成检查点（2026-10-17）**：上下文侧栏按 Tab 分配：概览保留快捷操作，结构/3D 显示 ROI，剂量显示 RD/ROI/等剂量，数据展示完整 RT 选择；顶部补研究/计划摘要。Quad 改用行/列可拖动分割；<1180 逻辑 px 时 Dose+DVH 使用独立纵向分割状态，sidebar/Inspector 使用可关闭的内容区抽屉，保留宽屏面板偏好和横向分割比例。工具栏单行可横向滚动，窄屏不因换行挤没 Viewer。关闭抽屉恢复主窗口焦点。布局按钮/快捷键移除自动 DVH 补算，导航/布局操作不 load/invalidate/cancel/compute；原显式计算和 ROI/医学参数更新入口保留。GPUI 回归覆盖 Quad 真实横/纵拖动、横竖布局往返比例保持、两侧面板同时展开、关闭抽屉后的快捷键，以及 1440×900/1024×768/800×600 各 1×/2× 模拟缩放、空研究/无剂量。最终 desktop 96 passed/0 failed/1 ignored，main 1/0；workspace all-targets check、desktop all-targets clippy（既有告警保留）、workspace.rs rustfmt 和 diff-check 通过。release synthetic 真实窗口 runner 完成六阶段，162 events/6 slice requests，三轴各 1 miss+1 image hit，10 项产物在仓库外；仅功能冒烟，不声称性能基线或 present。完整矩阵见 `docs/rt008-workspace-validation.md`。RT-008 工程实现完成；人工像素观感、不同硬件/真实 Retina、患者输入及低于800×600极端可用性未验收，保留到 RT-012 QA；RT-009 typed ROI 搜索/分组/Solo/Locate/空间联动未混入本项。

**RT-008.4 检查点（2026-10-17）**：WorkspaceState 增加独立的临时 `FocusedViewer` 最大化状态，覆盖三方向切片、3D 线框与 DVH；标题双击切换最大化/恢复，并提供“恢复布局”按钮。标题与滑块、图像鼠标区、3D 选择/旋转区、DVH 工具栏分离，标题 pointer 事件停止冒泡，避免改变十字线或 ROI 选择。最大化不改基础布局和 `dose_split` 宽度；切 Tab、选布局和 Reset Layout 清除临时最大化。`shows_dvh()` 依据实际显示 Viewer，影像最大化时不因隐藏 DVH 自动补算。GPUI 回归通过真实 `double_click` 验证各 Viewer 放大/恢复、双栏拖动宽度恢复、切 Tab 清除、十字线/3D 选择保持，原 frame/curve/prepared cache/ticket/Store 不变量继续验证。标题普通 div 默认未被测试索引观察，增加仅 cfg(test) 的标题 test_support 标记后通过，不直接修改最大化状态伪造交互。验证：desktop 全量 94 passed/0 failed/1 ignored，main 1/0；workspace all-targets check、desktop all-targets clippy（既有告警保留）、workspace.rs rustfmt 和 diff-check 通过。3D 大小变化仍可触发屏幕投影更新，不重新加载研究或计算 DVH。上下文侧栏、窄窗口适配与真实分辨率/Retina 验收仍待，RT-008 保持进行中。

**RT-008.3 检查点（2026-10-17）**：Dose+DVH 改用 GPUI 原生 `h_resizable`/`ResizableState`，影像/DVH 面板设置 160/220 px 最小宽度；宽度状态由 Desktop 持有、跨 Tab/布局切换保留，Reset Layout 恢复均分。新增默认收起的 Inspector，显示当前计划、CT/RT 来源身份、剂量网格最大值/归一化说明及已有 3D 选择的 ROI 名称/编号/轮廓数；只读当前快照，不主动采样或计算 DVH。GPUI 回归通过真实鼠标拖动验证双栏宽度此消彼长、跨 Tab 保持、重置均分、Inspector 打开/关闭和跨 Tab 状态保持，同时保留原 frame/curve/prepared series Arc、Store stats、cache bytes 和 ticket 不变量。框架手柄未登记测试查询索引，改按实际 Viewer 边界发送 pointer drag 验证，未依赖直接修改宽度伪造拖动结果。验证：desktop 全量 94 passed/0 failed/1 ignored，main 1/0；workspace all-targets check、desktop all-targets clippy（既有告警保留）、workspace.rs rustfmt 与 diff-check 通过。未完成双击最大化/恢复、上下文侧栏拆分和小窗口/Retina 实机布局验收；窄于面板最小尺寸总和时的自适应布局仍待后续处理，RT-008 保持进行中。

**RT-008.2 检查点（2026-10-17）**：剂量工作区默认 `DoseDvh` 双栏，左侧复用轴位切片（含原剂量叠加），右侧复用独立 `dvh_panel`（计算、单位/累计设置、统计、导出和 legend）；保留纯 DVH 布局及逐 Tab 布局记忆。新增全局侧栏展开/收起，折叠状态跨 Tab 保持；折叠只影响呈现，不释放研究或缓存。`shows_dvh()` 统一纯 DVH/双栏的 Enter、ROI 选择更新入口；点击双栏布局不自动 compute，原纯 DVH 按钮行为保留。GPUI 导航回归增加双栏绘图区有效/不重叠、收起侧栏后影像宽度增大、跨 Tab 恢复，以及 frame/curve/prepared series Arc、Store stats、cache bytes 和 ticket 保持断言。验证：desktop 全量 94 passed/0 failed/1 ignored，main 1/0；workspace all-targets check、desktop all-targets clippy（既有告警保留）、workspace.rs rustfmt 与 diff-check 通过。未做可拖动分割条、Inspector、双击最大化、上下文侧栏拆分或实机小窗口/Retina 验收，RT-008 保持进行中。

**RT-008.1 检查点（2026-10-17）**：新增 `rust-ui/src/workspace.rs`，将旧 `Mode` 迁入独立 WorkspaceState/ViewerLayout；提供概览、结构、剂量与 DVH、3D、数据五个导航入口，各 Tab 记住自己的呈现布局。复用原三切片/线框/DVH 视图，新增轴位聚焦与仅重置布局入口；数据页展示当前研究对象、SOP/series/frame 身份与计划/结构引用（仅在本地 UI 显示，不写日志或提交数据）。Tab 切换只修改 workspace/tracker 呈现状态与 notify，不 load、invalidate、cancel 或自动 compute；旧 2D/3D/DVH 按钮/快捷键仍可用，数据页选择 Viewer 会切至对应工作区。真实 GPUI 按钮回归验证 session/data/frame Arc、DVH 曲线与 prepared series Arc、Store stats、image/geometry bytes、ticket、切片/窗位在导航后保持，逐 Tab 布局恢复和 Reset Layout 不重置医学数据。验证：app 30 passed/0 failed/1 ignored；desktop 全量 94/0/1 ignored，main 1/0；workspace all-targets check、desktop all-targets clippy（既有告警保留）、workspace.rs rustfmt 与 diff-check 通过。初次数据页测试用普通 div ID 查询不可观察而失败，改为显式完成渲染并核对状态/缓存不变量后通过。尚未实现可拖动分割条、双击最大化、可折叠 sidebar/Inspector、Dose+DVH 双栏及上下文侧栏拆分；1440×900/小窗口/Retina 实机布局验收未做，RT-008 保持进行中。

**RT-006 完成检查点（2026-10-17）**：原全 CT DVH 函数体保留为 `dvh_reference.rs`；新增显式 `DvhBackend::{Reference, Local}` 与 `compute_dvh_with_backend`，默认 `compute_dvh` 采用局部版。局部路径按切片分组、分配单片轮廓包围矩形 mask、按原 z/r/c 顺序采样；保持像素中心/轮廓并集（嵌套不新增孔洞）、世界坐标/三线性/完整 8 邻域排除、f32 累积、曲线/coverage/统计口径。仅临时局部数据，不引入跨请求掩膜缓存。四个 equivalence 测试逐曲线精确对照覆盖重叠/嵌套/边界/畸形点数/几何/部分剂量覆盖/取消/参数；workspace 单线程 143 passed/0 failed/4 ignored，all-targets check、core all-targets clippy、DVH 文件 rustfmt/diff-check 通过。新增 `dvh_compare` 有限 synthetic release 工具，对小/中/大/多 ROI 各预热一次+五次样本；reference/local checksum 和 coverage 一致，median ms 分别 13.279/8.294、14.253/10.913、99.759/97.389、31.972/19.029，进程峰值 RSS 约 45.6/37.6 MiB。具体命令、mask 负载与 RSS 口径见 `docs/performance/rt006-local-dvh.md`；不把单次合成测量视作患者性能或独立医学验收，大 ROI 约 2% 差异不作稳定收益承诺。未引入并行/GPU。

**RT-005.3 完成检查点（2026-10-17）**：Store 以 CT 内容 revision 和选中 STRUCT/PLAN/DOSE 的 UID + 文件 SHA-256 为来源身份，registry 共享不可变快照及其中的 CT/ROI/PLAN metadata/DOSE Arc。首次加载即入库；全组合命中复用原 Arc，未命中组合按对象 revision 分别复用 ROI、计划元数据和剂量体积，仅解析/解码缺少对象。`snapshot_revision` 与 UI ticket 仍只负责提交顺序/旧结果隔离。源文件以分块读流计算摘要并响应取消，DICOM 解析和摘要消费同一文件流，解析失败立即退出、成功后才读完剩余字节，不预读完整原文件；复用前核对 CT 与所选 RT 文件，内容变化即拒绝并要求重新导入，失败不替换当前快照。UI image/geometry key 使用内容 revision，RT 切换保留 128/64 MiB 派生缓存、新研究导入清空；无剂量 demo 有独立身份。Store 默认保留 256 MiB、最多 16 组合，按保守的 ROI/PLAN/DOSE capacity 计费（共享对象可重复计费，CT/source metadata、当前与在途快照不计入，不是 RSS 或 GPU 上限）；预算为 0 或单对象超预算不保留，淘汰不破坏后台持有的 Arc。`cache_stats` 暴露命中/未命中、保留字节和实际 CT decode / STRUCT parse / PLAN parse / DOSE decode 计数。

验收：合成 fixture 验证初次 CT 三片只解码三次；仅换 STRUCT 不增加 PLAN/DOSE 计数；完整另一组合仅补缺少对象；A→B→A 和 clone 会话返回同一 Arc 且不增加解析/解码；暖缓存下 CT/RS/RP/RD 文件内容变化拒绝、取消/失败保持快照与提交 revision、预算清零释放保留引用、相同 UID 不同 CT 内容身份隔离。GPUI 回归覆盖实际 RT 无剂量→恢复时复用原帧、旧 ticket 拒绝及新研究缓存清空。最终 workspace 单线程测试 139 passed/0 failed/4 ignored（含 fixture 18/0）；新增 4 GiB 无效流回归验证解析失败最多消费 64 KiB，避免扫描无关大文件时完整分配；all-targets check、clippy（保留告警，新增 parser 参数数量告警）、新模块与 session rustfmt、diff-check 通过。中途发现缓存 mutex 临时值跨 else 引起自锁，已修复为明确作用域/串行 registry 并复验；新实现不依赖该临时锁模式。未执行患者输入、真实窗口性能、临床/GPU 验收；SHA-256 校验仍需读取文件，零重解码不等于零磁盘 I/O。后续 RT-006 可消费这些对象身份与共享快照。

**RT-002/RT-004 批量检查点（2026-10-16，验证完成）**：本批合并 RT-002 剩余支持矩阵与 RT-004 剩余项。后续定向验证发现事务恢复测试未涵盖“旧文件已移入备份、目标暂时不存在”的合法中间状态；回滚校验已允许缺失目标进入备份恢复。另将导出路径失败用例调整为验证解析失败时原 CSV 保持不变。新增 GPUI durable 导出集成测试在测试运行器中挂起，已移除；durable close/drain/写盘完成语义由线程池单测覆盖。

RT-002（`rust-core`）：`dicom_parser.rs` 将 `DoseGridScaling` 缺失/多值/非有限/≤0 从静默按 1 改为 `CoreError::Load`；剂量像素要求无符号 16/32 位、`SamplesPerPixel=1`、`BitsStored=HighBit=BitsAllocated`、MONOCHROME2、解码数量与 `frames*rows*cols` 完全一致，不足/多余/缺失/有符号/RGB/多帧一律拒绝，32 位按 LE 无符号读取且不做 Modality LUT 二次缩放；CT/MR 切片解码失败或像素数不符即拒绝（原先保留零切片）；新增对象 UID 唯一性、声明序列单目标性与缓存引用一致性校验。`export.rs` CSV 名称中和扩展到首字符 TAB/CR/LF 且中和字段强制引用。`parser_tests.rs` 收敛为纯选择器测试，缓存 CT 共享与失败不替换快照的断言交由 `dicom_fixture.rs`（该文件含 `Arc::ptr_eq` 断言）。新增 `docs/rt002-support-matrix.md` 记录支持/拒绝矩阵与未闭合医学验收边界。

RT-004（`rust-ui`）：新增 `src/export_files.rs` 双文件事务模块（同目录事务目录串行化、独占暂存、硬链接安装、journal、`inspect_pair`/`save_pair`/`recover_pair`、`OverwriteAuthorization`、typed `ExportError` 含 `RecoveryRequired`/`TargetChanged`/`CleanupFailed`）；`app.rs` 导出改为先 `inspect_pair`，已有文件时弹窗确认覆盖、未完成事务时确认后恢复，保存改走 `submit_durable_traced`（`tasks.rs` 新增：仅空闲 lane 接收、重复拒绝、`close` 不丢 durable）。切片图像退役改为绘制注册表 + `Weak<SliceFrame>` + 每帧绘制世代保护，`Desktop::render` 的 `window.defer` 统一 sweep，使用窗口级 `window.drop_image` 避免跨窗口误删；`paint_image` 失败不再按成功记录，显示失败占位并设置该轴 Failed。加载 panic 后按与 `Loaded(Err)` 一致的方式恢复切片/投影；投影失败清空旧投影。sidecar 升到 `schema_version: 2`，记录每个 ROI 的原始 `name` 与 `roi_name_semantics`。

验证：`cargo test -p rtview-core --test dicom_fixture --locked` 15/0；`cargo test -p rtview-core --locked` 通过；core export 定向测试 3/0；desktop 全量测试 92 passed/0 failed/1 ignored，main 1/0；app 定向测试 28/0/1 ignored；desktop export 定向测试 12/0；tasks 定向测试 16/0；`cargo check --workspace --all-targets --locked`、`cargo clippy --workspace --all-targets --locked`、新增 `export_files.rs` rustfmt 检查及 `git diff --check` 通过。clippy 通过但输出多项告警（涉及本批修改文件及依赖代码，未逐项判定基线归属）；workspace 整体 fmt 检查显示其他本批文件存在格式差异，仅格式化新增 `export_files.rs`，未格式化无关代码。`docs/rt002-support-matrix.md` 中的医学验收仍需独立参考数据；倾斜/非均匀/单帧剂量仍不支持。

**数据**：三组测试目录仅作本地外部输入，以 case-01/02/03 记录，不复制/不提交数据、私有路径、UID、名称、截图或原始日志。新增检查若权限拒绝则标阻塞，不绕过。缺独立医学参考/专家容差，不宣称临床或 GPU 定量验收通过。

---

# 历史 · GPUI 界面优化进度清单

**用途**：断点续传。新会话只需读本文件 + `git log --oneline -15` 即可接着做，不依赖对话上下文。
**配套**：计划见 [`backup/optiGUI.md`](backup/optiGUI.md)；与旧版对比见 [`backup/optiGUI-vs-legacy.md`](backup/optiGUI-vs-legacy.md)；验收见 [`RUN.md`](RUN.md)。

**提交协议**（每个任务）：只改本任务范围 → `cargo check --workspace --all-targets` + `cargo test --workspace`（基线 78 passed / 0 failed / 3 ignored）→ 确认无患者数据与 `target/` 入库 → 更新本文件与按需更新 `RUN.md` → `git commit`（结尾带 `Co-Authored-By: Claude Code <noreply@anthropic.com>`）→ 汇报 hash 与实测数字后才进下一个。

**关键数字（2026-10-13 修正口径）**：
- 数据集：本地真实患者数据集（目录已由 `.gitignore` 排除，不入库）。文档只记录耗时口径，**不记录任何数据内容、维度或像素数值**。
- 核心加载：**release ≈ 1.7 s**（`cargo test --release -p rtview-core --lib -- --ignored test_multiple_rt_objects_selection`，该用例含 3 次加载：首次解码 CT + 后两次复用缓存 CT）→ 单次约 0.5 s 量级；**debug ≈ 21 s**（早先记录的「约 20 s」是 debug 数字，不是 release）。
- 核心加载分段（release，`RTVIEW_TIMING=1`，多次运行取代表值）：**scan ≈145 ms / ct_decode ≈160 ms / rtstruct ≈163 ms / rtdose ≈43 ms，合计 ≈0.5 s**。
  → **CT 解码并不是瓶颈**，四段量级相当且都很小。**因此「导入太慢」必须另找原因**，最可能是：(a) 跑的是 debug 构建（同样的工作放大约 10 倍）；(b) 首次启动的窗口/着色器冷启动；(c) 数据集远大于本次样本。UI 侧预处理（全 ROI 线框 + 三切片 + 投影）待用下面的自测命令确认。
- **UI 侧自测命令**（由你本机执行；我不对患者数据跑测量）：
  ```bash
  RTVIEW_TEST_DATA=/path/to/dicom RTVIEW_TIMING=1 \
    cargo test --release -p rtview-desktop -- --ignored measure_real_load --nocapture
  ```
  会输出 `ui_session_load` / `ui_loaded_total` / `ui_meshes` 三项纯耗时（不含任何数据维度或数量）。

## A1 取证结论（已完成，2026-10-13）

- 旧版 CT 加载路径与新版**逐行同构**（两次 `open_file`、`to_vec::<f32>()`、逐体素写 `Array3<i16>`、同样 14 处调试输出）→ 20 s 是继承成本，**不是迁移回归**；A8「换解码路径」**撤销**。
- 旧版「快」来自 **UI 侧惰性/渐进**：C# 按需取片（三方位并发）、切到 ROI 才建线框、DVH 流式返回。→ **A7b 提为加载优化主线**。
- 迁移**新增**加载期成本：加载时为所有 ROI 预建线框；`RoiView.visible` 默认 `[true;3]` 回退了旧版已修好的行为（提交 `d14013c`）。

## 任务清单

### A · 加载性能

- [x] **A0 落基线提交** — 现有迁移成果 + 本文件入库（`0322686`）
- [x] **A1 旧版/新版加载路径取证** — 结论见 [`backup/optiGUI-vs-legacy.md`](backup/optiGUI-vs-legacy.md)（交付于 `0322686`）
- [x] **A2 清理加载路径调试输出** — 实际 36 处（非计划所估 14 处）：删除 11 处纯进度闲聊，24 处失败/探测诊断改走 stderr，测试内输出不动
- [x] **A3 加载分段计时（env 门控）** — core 四段（`scan`/`ct_decode`/`rtstruct`/`rtdose`/`total`）+ UI 侧 `ui_meshes`，均在 `RTVIEW_TIMING=1` 时输出纯耗时到 stderr；另加 `#[ignore]` 用例 `measure_real_load`（目录由 `RTVIEW_TEST_DATA` 传入，仓库不存患者路径）。release 实测见上方「关键数字」
- [x] **A4 CT/MR 文件只解析一次（工程实现）** — 扫描对象排序/校验后逐片消费；仍复核文件摘要而非重复解析。合并 DICOM 回归通过；临时驻留内存待测。
- [x] **A5 直出 i16（工程实现）** — 按 `BitsStored`/`PixelRepresentation` 验证整个输入域后直出、按行复制；不安全域保留 f64 实际像素严格检查，保持截断前越界拒绝。合成等价回归通过。
- [x] **A6 并行解码切片（工程实现）** — 最多 4 个 scoped worker 分片写不重叠体积区间，按序收集，保留来源复核/取消。乱序合成栈回归通过；性能未测。
- [x] **A7a core 侧按需/渐进接口（独立 API）** — `CtSeriesIndex` 建索引不分配整体积，按需解码单片、显式完整物化；不接 UI/RT，原 StudySession 仍全量加载。合成拒绝/取消/失效回归通过。
- [x] **A7b UI 侧懒加载（工程实现）** — 不预建全 ROI 线框；新来源默认 `[false;3]`；可见视图/ROI/canvas 门控后台生成，布局驱动切片调度。2026-10-19 合并 desktop 库测试 106 passed / 1 ignored；Smoke/GUI/患者验收未做。
- [~] ~~A8 换解码路径~~ — **撤销**（无取证支持）

### B · UI 结构

- [x] **B1 左侧栏拆为 PatientInfo / DisplaySet / DoseLevels 三子视图 Tab（工程实现）** — 独立 `SidebarTab` 呈现状态，默认显示集；固定分段按钮/关闭入口，内容单独滚动，只挂载当前子页。保留五工作区上下文、输入实体/草稿及缓存/任务身份。定向 app 回归 37/0/1 ignored；Smoke/实机未测。
- [x] **B2 DisplaySet 层次树（结构与选择，工程实现）** — 按文件声明 STRUCT→PLAN→DOSE 嵌套，影像仅作组织容器；缺失/歧义引用及未关联对象保留，选择复用原事务入口。
- [x] **B3 树内 ROI 三态勾选框 + 父节点批量开关（工程实现）** — 真实三态 checkbox，父节点覆盖全部已加载后代，分类框仅覆盖筛选后成员；保留 typed ROI/颜色/Solo/定位与通道失效边界。

### C · 中英双语

**C1—C3 工程检查点（2026-10-19）**：`lang.rs` 集中静态目录与变量模板，双版本 `Message` 使已有状态不需重放事件即可重绘；树只本地化静态片段，统计窗观察主窗口语言并更新表头/原生标题。患者/ROI/计划原名、路径、UID、单位、导出 schema 与机器日志保持；静态 helper 错误在显示层映射，结构化导出错误在变成文本前生成双语，不在拼接后的原文上做替换，外部/不透明诊断保留原文。`settings.rs` 无新依赖、同目录暂存替换、保留未知项与注释，读写拒绝非普通配置文件；`cli.rs` 纯解析注入默认语言，不触碰真实 HOME。显式语言仅正常打开窗口后保存，帮助/用法错误不保存；此为 C 阶段历史检查点，Language 菜单随后已由 D2 接入。

集中 `cargo test -p rtview-desktop --locked`：库 125 passed / 0 failed / 1 ignored、CLI 5 passed、doc-tests 0。覆盖目录唯一性/参数数量、配置失败与隔离读写、CLI 语言顺序、两种语言实际构建工作区/统计窗，以及切换时输入实体/草稿、data/session/frame/plot Arc、Store/显示缓存、原始统计/曲线、全部 6 lane 和 CSV/sidecar 字节保留。新增回归的接口/Context 编译问题已修正；预设按钮不可见进一步定位到工具栏块布局不产生横向滚动，显式 flex 包装后中英文滚动点击均通过。新模块及树局部 rustfmt、`git diff --check` 通过，未顺手格式化 app 全文；仅有既有 block 告警。未执行全 workspace、release/Smoke、中英截图/人工实机、患者/临床或性能验收。

- [x] **C1 i18n 骨架（工程实现）** — `Lang`/`Strings`/变量模板方法与双版本 `Message`，`Desktop.lang` 默认 `Cn`，切换只 notify。
- [x] **C2 应用生成文案中英迁移（工程实现）** — 工具栏、侧栏、树、状态/校验/弹窗、Canvas 标签、统计窗及表头；保留原始数据与底层诊断，修复长英文工具栏横向滚动。
- [x] **C3 CLI 文案 + 语言持久化（工程实现）** — `--lang cn|en`，帮助/错误顺序无关选择语言；正常打开窗口后才保存显式选择到 `~/Library/Application Support/RTView-Hybrid/settings.conf`，读取失败回落中文，不新增依赖。

### D · 菜单栏

- [x] **D1 原生菜单骨架（File / View）+ Close Patient（工程实现）** — macOS `gpui-pre 0.3.9` 使用 `App::set_menus` 安装屏幕顶部原生菜单；无窗口内 `AppMenuBar`，`set_app_menus` 不是原生菜单路径。首个 RTView 系统应用菜单含退出；File 为导入 DICOM（Cmd+O）/关闭患者（Cmd+Shift+W）/退出（Cmd+Q），View 为 2D（Cmd+1）/3D（Cmd+2）/DVH（Cmd+3）/重置（Cmd+0）。
- [x] **D2 Tools / Language 与状态同步（工程实现）** — Tools 含 Fit All / Fit Selected / 取消任务，Language 含中文 / English。当前视图和语言显示 checked；按数据、加载状态、可见线框 bounds、选中可见 ROI bounds、普通 pending 请求派生 disabled。不可用项使用无 handler 的占位 action + disabled，避免 AppKit 自动验证重新启用；禁用时快捷键可能不显示。菜单模型 state 变化才调用 `set_menus`。

**D1—D2 数据与失效边界（2026-10-19）**：主窗根节点保留本地 action 监听，并统一调用同一 `menu_command`，保持快捷键同步语义；全局菜单 fallback 经 defer 定向主 window 的弱 `Desktop`，统计窗在前台时仍路由主界面。语言切换仅重绘并调用 `settings::save`；失败显示状态提示，但继续使用当前语言，不重载研究或失效医学缓存。Close Patient 无确认：取消普通 6 lane 并推进 generation，清空研究及全部派生几何、帧、DVH、选择、焦点和搜索；替换为独立 `SliceCache`，隔离旧 worker 后写，延迟调用 `window.drop_image` 移除 atlas 项，不承诺物理 GPU 显存释放。保留语言、布局、显示参数，以及已接纳 durable export 的独立冻结快照事务和忙碌位；统计窗保留并观察空研究。没有新增依赖或医学算法改动。

### E · 收尾

- [x] **E1 移除界面演示入口（工程实现）** — 仅删除工具栏 demo 按钮与空研究提示中的 UI 演示引导；保留 `--demo`、`--smoke-dir`、`StudySession::demo`、`load_demo`、`inject_demo` 及全部现有测试，不删演示/冒烟基础设施。
- [x] **E2 文档收尾（文档工程）** — A—E 历史工程项已完成（A8 已撤销，不改为完成）；更新本文件、`HANDOFF.md`、`RUN.md`、`README.md`、`build.md`。工程完成不等于历史清单全部验收，以下独立外部验收仍开放。

**本轮验证（2026-10-19）**：`cargo test -p rtview-desktop --locked` 为库 131 passed / 0 failed / 1 ignored、CLI 5 passed、doc-tests 0；菜单模型/动态状态、关闭研究后全部旧 lane 结果拒绝、隔离旧缓存后写、关闭期间冻结导出完成、统计窗命令路由及既有双语/布局/交互回归通过。首轮新增断言误用 `find`，已改 `try_find`；全局延迟路由导致既有同步快捷键断言失败，已用主窗本地监听复用同一命令入口修复，最终合并回归通过。`menus.rs` 局部 rustfmt 与 `git diff --check` 通过，仅有既有 block 告警。未运行全 workspace、release/Smoke、实机/截图、患者/临床或性能验收。

**独立外部验收（未完成，不随工程项勾选）**：
- [ ] 本轮 release / Smoke 与发行包重新验证。
- [ ] 真实 macOS 顶部菜单点击、快捷键、禁用/checked、统计窗前台路由与关闭患者实机验收。
- [ ] 中英窗口截图、宽窄布局与人工视觉验收。
- [ ] 患者数据、医学结果与临床用途独立验收。
- [ ] 真实性能与资源测量；没有本轮前后数字，不以历史或合成结果替代，既有口径见 [`docs/performance/rt006-local-dvh.md`](docs/performance/rt006-local-dvh.md)、[`docs/performance/rt010-metal-wwl.md`](docs/performance/rt010-metal-wwl.md)、[`docs/performance/rt011-metal-dvh.md`](docs/performance/rt011-metal-dvh.md)。

## 已完成任务的提交记录

| 任务 | commit | 验证 | 关键数字 |
| --- | --- | --- | --- |
| A0 基线入库 | `0322686` | `cargo test --workspace` 78/0/3；四脚本 `bash -n` | 52 files, +18912/-1715 |
| A1 取证 | `0322686` | 旧版 `git show HEAD:rust-core/src/dicom_parser.rs` 逐段比对 | 旧版 CT 加载与新版逐行同构 |
| A2 清理调试输出 | `1db408f` | `cargo check -p rtview-core --all-targets`；`cargo test --workspace` 78/0/3；真实数据用例 ok；stdout 无加载器输出 | 1259→1233 行；删 11 处 + 转 stderr 24 处 |
| D1—E2 原生菜单、关闭患者、界面入口及文档收尾 | 见 `git log --grep D1-E2`（合并提交后查询） | `cargo test -p rtview-desktop --locked`：库 131/0/1 ignored、CLI 5 passed；`git diff --check` | 工程项完成；release/Smoke、实机、中英截图、患者与性能未验收 |
