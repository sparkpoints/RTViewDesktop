# RTView-GPUI 项目指令

## 禁止过度测试和验证，只做必要的测试。

## 项目结构
- `rust-core/`：DICOM 数据模型、解析、切片、DVH、轮廓线框与导出算法。
- `rust-ui/`：GPUI 桌面界面、交互、任务调度、显示缓存与观测工具。
- `backup/`：已归档的 C#/Avalonia 旧界面、专用 gRPC adapter、协议和历史资料；不属于主 workspace，不并入 GPUI 构建或打包。
- `scripts/`：构建/打包和性能观测脚本；`docs/` 与根目录 Markdown 记录规范和验证状态。

## 探索与修改
- 从 `.codegraph/` 或 `.understand-anything/` 项目索引开始（若存在）；否则先按文件名和符号定向搜索。
- 只读相关文件及附近依赖，避免无目的扫描仓库或重复读取未变化文件。
- 遵循现有模块边界、命名、注释密度和 Rust 格式；优先小而局部的改动。
- 不顺手格式化或重构无关代码，不清理已有告警，除非任务要求。
- 先说明跨模块架构改动及数据/缓存失效边界，再实现。

## 算法与医学数据边界
- `rust-ui/src/plot.rs` 是 DVH 绘图坐标、边界和最近点交互的权威实现；优化 UI 缓存时复用 `plot_points`、`PlotBounds::from_series`、`nearest_point`，不要复制或改变其数学语义。
- `rust-core/src/dvh_stats.rs` 的 `statistics` 是 DVH 统计权威实现；显示层缓存必须以原始 `DvhCurve` 结果为依据，不修改统计口径。
- 不把合成演示、工具基准或单一数据样本表述为患者验收、临床验证、完整性能基线或 GPU present 结果。
- 不将患者 DICOM、UID、姓名、私有路径、截图或原始诊断日志复制进仓库或提交；按既有脱敏/外部输入流程处理。
- 主程序仅保留 Rust + GPUI；旧 UI 和 gRPC 已移入 `backup/`，历史对照不表示其仍是主构建的一部分。

## 构建与验证
- 根 `Cargo.lock` 纳入版本控制；Cargo 验证优先使用 `--locked`。
- 从目标模块的定向检查/测试开始；若任务影响 workspace，再运行相应 workspace 检查。不要声称运行过未实际执行的命令。
- Python 工具测试使用 `python3 -I`；不要把外部/下载输入作为脚本或构建工具的当前目录。
- 不提交 `target/`、`dist/`、测试数据或其他生成产物。
- 任务完成时用中文简要列出修改文件、行为变化、实际验证结果和未解决事项。


## Token-Efficient Development Mode

Objective:
Minimize token consumption without sacrificing correctness.

### 1. Code Exploration
- Start with file names and symbols.
- Never read the entire repository by default.
- Read the smallest relevant code region.
- Avoid rereading unchanged files.

### 2. Tool Usage
- Prefer targeted commands.
- Limit stdout and stderr to relevant information.
- Do not retry a failed command without diagnosing the failure.
- Run focused tests before full test suites.

### 3. Implementation
- Make minimal, localized changes.
- Do not refactor unrelated code.
- Avoid unnecessary explanations between tool calls.
- Batch related edits when safe.

### 4. Context Management
- Keep a short task-state summary.
- Record important design decisions in project files.
- Avoid repeating analysis already completed.
- Recommend context compaction when appropriate.

### 5. Communication
- Be concise.
- Report results rather than narrating routine actions.
- Explain unexpected failures and important tradeoffs.
