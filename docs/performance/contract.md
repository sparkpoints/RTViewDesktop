# RT-001 测量契约

## 来源与范围

| 模式 | 固定来源 | 入口 | 当前验证 |
|---|---|---|---|
| A | 原项目 `ca2dc0f` 的 Rust 服务+C# | 显式提供外部旧版源码/可执行入口 | 尚未准备/未测；本仓库不含旧历史 |
| B | 归档旧链路的新 core+gRPC+C# | 显式提供外部恢复后的旧版入口；历史脚本见 `backup/run-legacy-gui.sh`，不是当前可直接运行入口 | 历史 core/adapter 自动测试通过；归档系统未重验，实际 legacy UI 未测 |
| C | 当前 core+GPUI；与 B 对照时须显式固定同一 core 来源 | `run-gui.sh` | 历史 workspace 自动测试通过；性能验收待做 |

来源基线为 BOOT-02 提交，导入追溯见 `docs/source/`。A/B/C 缺任一路，不称完整对照。B 必须统计客户端+服务端进程集合，不能只用服务 RSS 与 C 单进程比较。A 旧 profile 与新 profile 的差异单列，不全部归因于 GUI。

运行前用 `python3 -I scripts/perf_manifest.py --output <外部新文件>` 采集来源、lockfile SHA-256、工具链、OS/CPU、SDK；该可选工具要求 Python 3.11+，桌面本身不依赖 Python。输出使用独占创建，不覆盖。null 是未采集，不是 0。GPU 型号/驻留量无可信输入时保持 null。

## 场景与时间定义

- 微基准：现有 `rust-core/examples/benchmark.rs` 的确定性 synthetic；只测 CPU 计算，不外推真实研究或 GUI。
- 应用缓存冷：新会话/进程，应用缓存尚空；系统文件缓存状态未知。不全局清缓存，不把新进程叫“磁盘冷”。
- 应用缓存热：同一进程重复相同输入，记录实际缓存命中；不同 slice/窗位参数另标 miss。
- 三组外部测试仅用 case-01/02/03；数据版本映射/校验保留私有，不提交路径、UID、名称、ROI 标签、图像或原始诊断。
- load、RT select、slice、projection、DVH、export 用 lane+generation+revision+进程内 request ID 关联。DVH 首曲线与最终完成分开。

| 阶段 | 含义 |
|---|---|
| request | 领域/UI 发起请求（不是 OS 物理输入事件时刻） |
| enqueue | 提交池；缓存短路不适用 |
| start | worker 开始执行 |
| compute_done | 计算/准备结束，发送结果之前；不含 UI 接收 |
| commit | UI 实际接纳当前 ticket 的结果；失败/旧 ticket 单列 |
| paint | 特定结果实际用于 canvas 绘制，不是成功 present |
| frame_callback | 相关绘制后框架下一帧回调；不等于 GPU completion/屏幕上屏 |
| present | 当前没有可靠关联接口，保持 unavailable |

缓存命中直接 request→commit→paint，不伪造 enqueue/start/compute 为 0 ms。未被显示的请求、superseded/cancelled/rejected/panic/stale/failed 单独统计，不混入成功时延；失败 UI 行为在 RT-003/004 修复，本轮只观测。

## 记录、统计和内存

- 使用单调时钟，事件时间单位 μs；报告时间单位 ms。事件只接受枚举白名单和数值，不接受任意患者文本/错误字符串。
- 观测默认关闭。显式设置输出文件才开启，create_new 防覆盖；有界缓冲，overflow 必须标记不完整，不能偷偷少算样本。
- p50/p95 用 nearest-rank：排序后第 `ceil(p*n)` 项（1-based）。空样本 null；报告 n，三次导入不足以稳定估计 p95。
- 端到端按同一 request 两时间差计算；不能相加阶段 p95 得到总 p95。并发输出不保证记录顺序，解析按 request/时间关联。
- ByteCache 的计费字节只代表 CPU 缓存 payload；不等于容量、共享快照、inflight、总 RSS 或 GPU residency。CPU/RSS 采样必须标进程、采样间隔、peak/快照口径；GPU unknown 不用 RGBA 大小冒充。
- 编译与依赖下载先完成，再运行产物；不计入启动/首帧。计时/trace 自身开销和启用配置明确列出。

## GPUI 观测入口（RT-001.3）

显式设置 `RTVIEW_TRACE_FILE` 为**源码仓库外、尚不存在的文件**即可启用；不设置默认无 trace。先完成 release 构建，再运行 `RTVIEW_TRACE_FILE=<外部新文件> ./run-gui.sh --demo`。患者输入仍只通过外部 `--folder`；trace 不记录输入/输出路径或任意诊断文本。本入口目前仅覆盖 C，不能据此宣称 A/B 已有同等观测。

- lane 0：load/demo/RT select；1–3：三方位 slice；4：projection；5：DVH；6：export。lane 0 的具体场景由外部 runner 标注，日志本身不含对象身份。导出没有参与 RequestTracker 最新请求取消：revision 为 0，用唯一 request ID 区分；不为观测改变其既有副作用行为。
- worker_done 是闭包退出，可能包含阻塞发送；compute_done 在最终结果发送前记录。DVH 计算阶段包含逐曲线传递的背压，first_curve 是首条曲线实际进入 UI 的时刻，不以首曲线充当最终成功。
- stale_result、pending_dropped、worker_panic、result_dropped 是独立诊断事件；一个请求只写一个 terminal。已 superseded/cancelled 后到达的旧结果仍记录 stale_result，不能重复生成 terminal 或记为 committed。
- 图像缓存命中和空投影直接 request→commit，不虚构 worker 阶段；空投影只是完成清空 UI，不是实际三维计算，应按场景区分。
- 正常退出先取消当前请求、关闭结果通道、等待 CPU worker，再显式封存 JSONL；不依赖所有 GPUI/图像引用先析构。封存或最后引用析构均只写一次 footer。框架退出等待超时/强制终止、缺 footer、overflow>0 或缺 request terminal 都不能当作完整测量。
- `RTVIEW_TRACE_UNAVAILABLE` / `RTVIEW_TRACE_WRITE_FAILED` 是静态脱敏故障标记。image_hit/miss、geometry_hit/miss 按实际 lookup 记录；image_bytes/geometry_bytes 是 ByteCache 当前计费字节快照，在 lookup/插入后读取，分别有 128/64 MiB 名义预算。共享几何可在两类缓存重复计费，eviction 后仍被 frame/worker 持有的对象不在 used_bytes 中，不能当净分配/RSS/GPU 驻留量。
- pending/running 是同一个 CPU 池所有 lane 的逻辑状态快照，不是队列等待秒数、线程 CPU 利用率或持有数据的总对象数。接收、worker 取走、worker 退出、close 清理 pending 时在池锁内读取；同 lane 替代不增加 pending 数，关闭 pending 为 0 但未退出 worker 仍计 running。禁用 trace 不扫描池计数。
- slice 已接纳 frame 与每轴诊断 trace 同步快照捕获，缓存命中属于此次新 request；在途/失败不替换旧画面的诊断来源。paint 是该 canvas CPU 闭包执行到尾部（现有 paint_image Result 仍被忽略），不是上传成功或图像真实可见。
- 每个 request 首次 paint 只登记一次 on_next_frame，禁用不登记；回调仅持诊断 trace，不持患者/frame/image/entity，也不 notify/再登记。frame_callback 是后续框架 tick；锁定 gpui-pre 0.3.9 的窗口循环先执行这类回调，再考虑 draw/present，不能等同 GPU completion/屏幕 present。未显示、封存前未收到回调的阶段保持缺项。默认 feature 无请求级可靠 GPU present 回调，present 仍为 null；test-support 的 simulate_next_frame 仅用于回归，不冒充实机运行。
- CPU/RSS 使用下述可选外部有限窗口采样，不与 trace 单调时钟原点强行对齐。

## 外部 CPU/RSS 采样（macOS 可选工具）

```bash
# PID 由实际启动操作取得；不要按患者路径/命令行搜索进程。
python3 -I scripts/resource_sample.py --pid <GPUI_PID> --mode C \
  --profile release --duration 60 --interval 1 --output <外部新文件.json>
# A/B 仅适用于外部恢复的旧版，必须显式提供客户端+服务端的完整进程集合；一个 PID 会被拒绝。
python3 -I scripts/resource_sample.py --pid <客户端_PID> --pid <服务端_PID> \
  --mode B --profile release --duration 60 --interval 1 --output <外部新文件.json>
```

- 只调用本机 `/bin/ps` 的 pid/time/rss/lstart 字段，不获取 command/args/env，不扫描进程列表、不 dump 内存或发送信号。PID+lstart 防常见复用但不是原子身份保证；lstart 仅在内存校验，不写原始值。profile/mode 是调用方声明，不是工具验证产物构建配置。
- CPU 累计 time 为该 PID user+system 时间，不加 `-S`、不自动累计子进程；区间 CPU%=相邻累计时间差/相邻查询中点的单调时间差×100。100% 对应一个逻辑核，多线程可超过 100%；首样本为 null。ps 累计时间有量化误差，短窗口可能全为 0；不使用 ps 的衰减 `%cpu` 冒充区间占用率。
- RSS 字段是当前 resident-set，KiB×1024 输出字节；不是 macOS physical footprint、malloc 净分配、GPU residency 或缓存计费。rss_total 是一轮显式 PID 采样的和，各进程查询非同时，记录每条 elapsed_us/query_us；observed_peak 仅是完整轮次的窗口内采样峰值，可能漏尖峰，不称全生命周期峰值。
- 每轮查询后休眠 interval（末尾按窗口截短），实际时刻以记录为准。有限窗口≤3600 s、间隔≥0.1 s、≤10000 名义轮次、≤16 唯一正 PID；不用脚本默认监控其他进程。独占创建输出，碰撞/错误参数不采样、不覆盖。
- 缺 PID、查询失败、PID 起始身份变化、CPU 计数倒退、时钟异常、手动中断或缺样时保存已采集部分和静态终止原因，并返回非 0；完整轮次与 partial 轮次分开，不把缺 PID 算作 0 RSS。工具仅 macOS，其他平台明确 unsupported；GPU 为 null。
- 此采样与 request trace 有独立单调时钟原点，未经同步只能按运行窗口对照，不强行配成 request latency。原始 JSON 放仓库外；真实应用 CPU/RSS 性能验收仍待 .6，当前测试进程短采样只验证工具可运行。

## Trace 完整性与统计工具（RT-001.5a）

```bash
python3 -I scripts/trace_report.py --input <外部trace.jsonl> --output <外部新report.json>
python3 -I scripts/test_trace_report.py
```

- 严格检查 schema/header/footer、事件计数、overflow=0、JSON 重复键、字段/枚举/整数白名单，以及每个 request 的固定身份、单 request/terminal 和单阶段。输入上限 64 MiB/100000 事件；不按文件顺序推断并发事件先后。
- enqueue 必须最终 start 或 pending_dropped；start 必须有 worker_done；committed 必须有实际 commit。排队成功不能缺 compute_done，paint/callback 必须有前驱；时间倒退、冲突缓存 lookup 不做猜测补齐。缓存命中/空投影可直接 commit，不补队列阶段的 0 ms。
- 按同一 request 的阶段差输出原始数值样本，以及全局、lane、worker/image_hit/direct 三条路径的 nearest-rank p50/p95/n。缺 paint/callback 保持 null，失败/取消等只计终态，不进入成功时延；已 committed 后出现 panic/stale/drop 诊断也保守排除并单列。不能只用混合路径的全局数字宣称冷/热性能。
- worker_done 和 commit 可能任意先后；DVH first_curve 是 UI 接纳时间，可能晚于 worker compute_done。记录这两种合法时序，不把 worker 完成冒充 UI 成功，也不把首曲线当最终 DVH 成功。
- 数值 max 仅是已记录缓存计费/pending/running 快照的观察最大值，不是 RSS/GPU/全生命周期峰值。present 为 null；空的完整 trace 明确 n=0，不能证明任何场景已执行。
- 不完整输入只保存静态 reason/status，不生成时延分位数，退出码为 2。输出独占创建，碰撞不读取输入、不覆盖；不输出原始文本、输入路径或任意错误字符串。profile/来源/场景需要配套运行清单，不由 trace 猜测。当前分析入口仅 C，A/B 未具备同等 trace 支持。

## CPU 逐样本微基准（RT-001.5b）

```bash
# 构建先完成；下面直接运行产物，不把 Cargo/编译计入样本。
cargo build --release --locked -p rtview-core --example benchmark
<target>/release/examples/benchmark 20000 --samples <外部新samples.jsonl>
python3 -I scripts/trace_report.py --kind benchmark \
  --input <外部samples.jsonl> --output <外部新report.json>
# 旧入口仍有效：benchmark 20000，只输出原来的每场景汇总。
cargo test --locked -p rtview-core --example benchmark
```

- 固定 synthetic-coordinate-gradient，slice/slice_isodose/DVH 三场景，每场景预热100次；不读患者、不建 GUI，不经过应用 SliceCache。application_cache=not_applicable，CPU 预热不当应用缓存热命中或 OS 文件缓存冷/热。
- `--samples` 可选，开启时每场景最多100000样本，ns 单调计时包含 compute 调用及原有结果 checksum；不含 StudySession 构造、预热、最终 checksum 累加、样本存储/文件写出。先分配有界样本容器，整场结束后写出；计时本身和场景间写出仍可能扰动后续运行，不称零开销。
- 未启用样本时保留原热循环与总平均口径；启用后的 stdout total/average 包含逐样本计时与容器存储开销，分位数只来自原始单次 compute 时长，不能把两者混作同口径比较。
- 样本 JSONL 独占创建，碰撞在预热/计算前退出；参数/输出错误为静态标记和非0。每场景样本序号从0开始，完成全部三场景才写 footer；中断/计算 panic 无成功 footer。
- `trace_report.py --kind benchmark` 严格检查固定 fixture/场景/预热/样本范围、完整计数、索引唯一/连续、单位与类型；输入上限64 MiB/300000样本。每场景输出 ms 的 nearest-rank p50/p95/n 及按索引排列的原始 samples_ns，不完整时无分位数、非0退出。源码/profile/features 仍由运行清单提供，不能从样本猜测 release。

## C 的同进程缓存重复入口（RT-001.5c1）

在已完成构建的桌面产物上运行 `--smoke-dir <外部空目录> --smoke-cache-repeats <1..100>`；只使用 synthetic demo，与患者 `--folder` 互斥。默认不重复，不改变普通 GUI/既有冒烟流程。

- 等初始三方位 frame 接纳并经过现有冒烟等待后，在同一 session/generation/参数下每轮重发三方位请求，轮间等待100 ms；再继续原线框、DVH、统计、CSV、退出流程。不计等待/编译为 compute。
- 新进程初始 slice 是应用缓存冷路径，不意味着 OS 文件缓存冷；重复请求必须通过 trace 的实际 image_hit 验证热路径，不能仅凭“第二次”断言命中。runner 应检查至少三次初始 miss 和每轮三次成功 hit；缓存容量/异常导致的 miss 必须显式失败或单列，不能补为热样本。
- 每次命中仍生成新 request/commit 并绑定该帧诊断；是否画出/收到 callback 按实际 trace，轮间等待不保证屏幕 present。只适用于 synthetic 三视图请求，不代表真实操作输入事件、DVH缓存或患者交互时延。

## 验收与门禁

每次报告记录源码提交/dirty 状态、profile、features、输入 case、参数、n、终态、缺项及真实命令。原始结果存源码仓库外，公开报告仅脱敏摘要。

三组本地数据通过只能证明工程兼容性，不能替代匿名可共享回归集、独立医学 reference 或专家容差。特殊 dose geometry/series 问题交 RT-002；没有 CPU/reference/生命周期及 GPU PoC 证据不默认 GPU 定量。
