# RT-011：Metal DVH histogram PoC

## 结论

2026-10-18 按明确指令跳过立项评估，完成独立、显式 `metal-poc` feature 下的 GPU DVH histogram 工程实验。默认 core 与 Desktop 仍使用 CPU Local DVH，不接入 GPU 后端。

三后端 synthetic 对照逐点完全一致：保留的全 CT Reference、默认局部 Local、Local 采样 + Metal atomic histogram。GPU 不可用或资源超预算时回退 CPU histogram。此次四种负载中 Metal 端到端均未优于 Local CPU，因此不默认启用，不据此推进生产接入。

## 算法与边界

- `rust-core/src/dvh_calculator.rs` 仍是掩膜、世界坐标、三线性剂量采样、完整 8 邻域排除、coverage、剂量分箱和累计曲线语义的唯一实现。
- 默认 `compute_dvh`/`DvhBackend::Local` 继续在遍历中直接累加 f32 体积，不分配逐体素索引，行为由既有 Reference/Local 精确等价回归保护。
- 新的 `prepare_dvh_histograms` 是显式实验接口，复用同一 Local 遍历，只导出每个已采样体素的 `u32` bin index、bin 数、voxel volume 与 coverage。它不会向 Metal 传患者标识、轮廓坐标或完整剂量体积。
- Metal shader 对 bin index 执行 `atomic_uint` 计数，并额外检查 sample 和 bin 边界。返回计数后，core 验证总数必须等于 `coverage.sampled_voxels`，再按既有 f32 单体素加法和剂量降序恢复累计曲线；取消检查覆盖采样、回调前、计数后和曲线恢复阶段。
- 名义输入 index + 输出 histogram payload 上限 64 MiB；长度限制为 `u32` 且核对设备 buffer 上限。这只是本次调用的 buffer payload，不是进程 RSS 或实际 GPU residency。
- 当前每个 ROI 每次调用都上传 index、分配并清零 output、同步等待、回读 histogram；没有跨请求 GPU cache，也不持有 GPU 资源。失败后该 renderer 停用 GPU，后续请求使用 CPU fallback。
- Metal 仅替换 histogram 计数。ROI mask 和 dose interpolation 仍在 CPU，因而本实验不能回答完整 GPU DVH 的潜在收益，也不能作为独立医学参考或患者验收。

## 复现与验证

```bash
cargo test -p rtview-core --test dvh_equivalence --locked
cargo test -p rtview-desktop --features metal-poc --lib metal_poc::dvh::tests --locked
cargo build -p rtview-desktop --example metal_dvh --features metal-poc --release --locked
./target/release/examples/metal_dvh --require-metal
./target/release/examples/metal_dvh --cpu-only
cargo clippy -p rtview-desktop --example metal_dvh --features metal-poc --locked
```

- core Reference/Local 等价回归：4 passed / 0 failed。
- 显式 CPU fallback 曲线等价：1 passed / 0 failed。
- release 工具构建、严格 Metal、强制 CPU、定向 Clippy、相关 Rust 格式与 `git diff --check` 通过。Clippy 保留仓库既有告警；PoC 新增代码无未处理编译错误。
- 对照工具先校验 Reference == Local == histogram 曲线（包括 dose、volume、coverage 和 ROI 顺序），再对四种 synthetic 负载每种交错执行三后端各 5 次，报告 nearest-rank p50/p95。编译、fixture 构造、首次三后端正确性调用及 Metal 初始化不计入样本。输入与 RT-006 工具同类，不含患者数据。

首次严格 Metal 有限窗口结果，单位 ms：

| 场景 | sampled | Reference p50/p95 | Local p50/p95 | Metal histogram E2E p50/p95 |
|---|---:|---:|---:|---:|
| small | 512 | 11.765 / 11.997 | 8.340 / 8.355 | 8.734 / 8.795 |
| medium | 196,608 | 14.224 / 14.564 | 11.103 / 11.201 | 11.825 / 12.121 |
| large | 6,912,000 | 104.180 / 104.823 | 109.568 / 110.698 | 119.447 / 119.826 |
| multi | 786,432 | 33.604 / 33.944 | 20.359 / 20.485 | 23.468 / 23.677 |

最终 shader 复验的 Metal 初始化单列为 120.566 ms。`histogram E2E` 包含与 Local 相同的 CPU 掩膜/采样、index 容器写入、每 ROI 上传/分配、atomic compute、同步回读和 core 曲线恢复，不含 UI commit/present。运行与 CPU-only 对照同期启动，存在进程间争用；五次 synthetic 样本不是稳定性能基线。

CPU-only 同样逐点一致，fallback reason 为 `explicit_cpu_only`。其 E2E p95 为 small 8.329、medium 11.304、large 116.824、multi 20.881 ms；用于验证回退，不用于跨进程精确性能比较。

## 后续门禁

本次已满足独立 PoC 和三后端工程一致性，但没有性能收益，故停止在 feature 隔离实验：

1. 不修改 `DvhBackend` 默认值，不接入 Desktop，不新增 GPU 缓存。
2. 不把 Reference/Local 自洽对照表述为独立医学验证；患者数据、独立参考及专家容差仍未完成。
3. 若未来 profile 证明 histogram 是主要瓶颈，需先设计复用 RT-006 稀疏表示的 GPU dose sampling + histogram，测上传、同步、回读、RSS/GPU residency、取消和设备失败；仍须保留 CPU reference/local fallback。
4. 本实验没有 GPU present 概念；`present` 与真实 GPU residency 保持 null。
