# RT-006 局部 DVH 工程对照

日期：2026-10-17。本记录只涉及合成 CPU 工程数据，不是患者性能基线、独立医学参考、临床准确性或 GPU 验收。

## 实现和回退

`compute_dvh` 默认使用 `DvhBackend::Local`；调用 `compute_dvh_with_backend(..., DvhBackend::Reference, ...)` 可显式回退原全 CT 实现。reference 函数体与优化前版本一致（忽略空白）。两条路径各自保留轮廓填充、世界坐标变换、三线性采样和分箱算法，便于对照。

局部版按轮廓平均层坐标的原有 rounding 规则分组，按切片升序处理；每片分配包围所有有效轮廓的矩形 mask，以原像素中心测试做并集，然后按行列升序采样。重叠体素仅计一次，嵌套轮廓仍按原有并集处理，不新增孔洞解释。不改变完整 8 邻域排除、体素体积、f32 累积顺序、曲线顺序、coverage 或 `statistics`。mask 不跨请求保留，因此无需新增缓存键或缓存失效规则。

局部 mask 峰值负载为最大参与切片的包围矩形面积，而非全 CT 体积。另有临时轮廓坐标、切片分组、histogram 和曲线内存；工具的 `peak_mask_payload_bytes` 只给本工具固定矩形场景的 mask 逻辑负载，不代表真实分配容量或总内存。非连续轮廓在同一切片相距很远时仍可能接近整片面积。

局部版缓存剂量网格最大值，首次计算仍完整扫描；后续请求复用该值，分箱不依赖显示摘要 `total_dose`。缓存仅持有网格的 `Weak` 引用，复用前核对实际 `Arc` 身份；替换网格或通过 `Arc::make_mut` 修改后重新扫描。克隆快照共享一个缓存槽，交替使用不同网格可能失去命中，但不会复用错误值。取消的扫描不发布结果，缓存命中也保留入口取消检查。测量重复计算时须明确预热已填充此缓存，不能将其收益表述为首次计算加速。

## 正确性验证

`cargo test -p rtview-core --locked --test dvh_equivalence`：4 passed。逐曲线完整 `PartialEq` 对照（包含每 bin 的 f32 数值、ROI 身份、名称、颜色、coverage 与回调顺序），无需容差放宽。

覆盖重叠/重复/嵌套/反绕序、负坐标与越界轮廓、空和畸形点数、层 rounding、旋转方向与非单位间距、部分/无剂量覆盖、完整邻域边界、重复及未知 ROI、无剂量/空网格/无效 step、预取消及首 ROI 回调后取消。既有确定性梯度和异向几何回归继续通过。reference 是旧工程算法，并非独立临床参考。

`cargo test --workspace --locked -- --test-threads=1`：143 passed、0 failed、4 ignored。workspace all-targets check、core all-targets clippy、新增/修改 DVH 文件 rustfmt、diff-check 通过；其他模块既有告警保留。

## 有限 release 测量

命令：

```sh
cargo build -p rtview-core --example dvh_compare --release --locked
/usr/bin/time -l target/release/examples/dvh_compare reference small
/usr/bin/time -l target/release/examples/dvh_compare local small
# small 替换为 medium / large / multi；每个后端独立进程。
```

本机 macOS，合成 CT/剂量体积 256×256×128，单位几何，确定性梯度剂量。小/中/大 ROI 分别为 8×8×8、64×64×48、240×240×120；multi 为四个 64×64×48 ROI。每进程构造输入后一次预热、五次 compute 样本。计时包含曲线 checksum，排除输入构造；RSS 来自 `/usr/bin/time -l` 的整个进程峰值，包含输入和运行时，单次进程结果存在噪声。

| 场景 | reference 中位 ms | local 中位 ms | reference 峰值 RSS bytes | local 峰值 RSS bytes | local mask 负载 bytes |
|---|---:|---:|---:|---:|---:|
| small | 13.279 | 8.294 | 47792128 | 39370752 | 81 |
| medium | 14.253 | 10.913 | 47792128 | 39419904 | 4225 |
| large | 99.759 | 97.389 | 47775744 | 39534592 | 58081 |
| multi | 31.972 | 19.029 | 47792128 | 39452672 | 4225 |

reference 每 ROI 的 mask 负载为 8388608 bytes，ROI 顺序执行，不乘 ROI 数。各对照场景的 checksum / masked / sampled 完全一致：

| 场景 | checksum | masked = sampled |
|---|---:|---:|
| small | 15252057637743915058 | 512 |
| medium | 2549720112854276724 | 196608 |
| large | 6341046820665652641 | 6912000 |
| multi | 14804132174392571776 | 786432 |

小/中/多 ROI 场景可见收益；大 ROI 计算仍以填充/采样为主，本次约 2% 的计时差不能视作稳定收益承诺。未引入并行、GPU 或跨请求 sparse mask 缓存，未运行真实患者输入。
