# BOOT-02 独立源码验证

日期：2026-10-13。Rust/Cargo 1.98.1。本次使用新建临时 `CARGO_TARGET_DIR`，未复用原项目的 target；源码目录无编译产物。

| 命令/检查 | 实际结果 |
|---|---|
| `cargo check --workspace --all-targets --locked` | 通过，独立完整编译约 45 s |
| `cargo test --workspace --locked` | 78 passed / 0 failed / 4 ignored，首次独立构建约 62 s；ignored 数据未读取 |
| `cargo clippy --workspace --all-targets --locked` | exit 0；继承的 core/grpc/UI 告警保留，未扩大 allow |
| `cargo fmt --all --check` | **exit 1**，已有 parser/fixture 等格式差异；未全仓格式化掩盖基线 |
| 四个运行/打包脚本 `bash -n` | 通过 |
| 本任务 `git diff --check` | 通过 |
| 无 `RTVIEW_TEST_DATA` 显式运行 ignored 测量 | 按预期失败，不再假记已测 |
| ignore 防护 | testData、testDatas、.perf 均被忽略 |
| 独立 Git 与来源保护 | 无 remote/alternates；原 69 个文件摘要与导入清单完全相同 |

`block 0.1.6` 仍有 future-incompatibility 提示。未测试 .NET legacy、实际 GUI 窗口、三组 DICOM、发行包或其他平台；这些结果不能写为通过。详细构建输出保留在执行会话的外部临时验证目录，未入库。
