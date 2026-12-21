# RT-012 wgpuOpti 检测阶段记录

日期：2026-12-18 · 环境：Apple M3（8 核）· 分支：feat/sfrt

对应 `docs/wgpuOpti.md` 第一部分（检测方案）。本文区分**已验证**（代码核实/实测）与**推断**。

## 背景问题

用户报告：打开患者后切换 CT 层「最开始有延迟，后续不卡」，询问是否存在后台启动任务。

## 结论（先答问题）

**是缓存预热行为，不是缺陷**（已验证，代码路径 `rust-ui/src/app.rs`）：

- **缓存命中路径是同步的**：`request_slice` 在滚轮事件内直接查 `ByteCache`，命中即当帧提交（`Commit`），不进后台队列、无排队。
- **缓存未命中才提交后台任务**：rayon 行并行 W/L 映射 + ROI 轮廓 + 剂量采样 → gray→BGRA 4 倍展开 → GPUI 图像上传 → 写缓存。首次浏览的每个层面都走此路径。
- 之后同批层面全部命中（同步提交），故「后续不卡」。512×512 一层 BGRA ≈ 1MB，图像缓存上限 128MiB ≈ 最多缓存百余层；滚回未缓存区仍会 miss。
- 打开患者时 lane 0 加载任务（DICOM 解析、RT 结构、剂量解码）在后台运行，与首批切层任务争抢 worker，加重首屏延迟。

**控制面抢占已实现**（wgpuOpti「优化步骤 1」无需重做）：`CpuPool` 每 lane 最多 1 个 pending 任务，新请求直接替换旧任务（`tasks.rs` `submit_job`）；`RequestTracker` 以 generation + revision + cancel 原子量做代际校验，过期结果不会覆盖当前层面。快速滚轮不会堆积。

## 检测 A：无头冒烟基线

`python3 -I scripts/run_smoke.py --output /tmp/rtview-detect-20261218 --repeats 20` → SMOKE_COMPLETE。合成 8×7×6 phantom，**不代表真实 CT 规模**：

- 66 请求全部 committed：60 image_hit / 3 image_miss / 3 geometry_miss；**superseded / pending_dropped / stale = 0**（有界负载无堆积）
- enqueue_to_start p50 ≈ 0.08–0.10ms；start_to_compute_done ≈ 0.26–0.28ms（phantom 极小）
- lane 0 加载 request_to_commit 210ms；commit_to_paint p50=50ms / p95=62ms（**空闲冒烟循环的帧调度延迟，非交互代表值**）；paint_to_frame_callback 0.25–3.26ms
- 快照：pending/running 峰值 3；image_bytes 峰值 2548B

## 检测 B：静态内存盘点（代码核实）

- **CT 无「四重冗余」**：`DicomData.pixel_data` 为 `Arc<Array3<i16>>` 单副本（2 字节/体素，已紧凑）；原始压缩字节解析后即释放；**不存在** f32 CT 副本。剂量为 `Array3<f32>`（体量小）。
- 切片缓存有界：images 128MiB / geometry 64MiB / washes 32MiB（`ByteCache` 按字节记账）。
- 每层切片产物：BGRA 4 字节/像素 + 几何缓存（gray + 轮廓点 + dose plane）。计划担心的冗余不成立；真实的小冗余点是 BGRA 4 倍展开与几何缓存中的 gray 副本（均 ~1MB/层量级）。
- 解析约束（bench 生成数据时核实）：CT 像素需 `PIXEL_REPRESENTATION=Signed`（负 HU 直出 i16 快路径）；RTDOSE 仅支持无符号像素。真实患者文件必然满足其一，否则加载被拒。

## 检测 C：真实规模合成 bench

工具：`/tmp/rtview-bench`（临时 crate，path 依赖 `rtview-core`，复用 workspace `Cargo.lock` 同版本依赖；**未入仓库，重启后失效**）。数据集：120 层 CT 256×256（signed，HU 含空气/骨/软组织分布）+ RTSTRUCT（1 ROI）+ RTPLAN + RTDOSE 256×256×120（unsigned，0.1 Gy/raw），共 ~31MB。

| 项目 | min | p50 | p95 | max |
| --- | --- | --- | --- | --- |
| StudySession::load ×3 轮 | 174.5 | 174.5 | — | 176.4 ms |
| axial gray（30 层） | 0.04 | 0.06 | 0.10 | 0.12 ms |
| axial ROI+dose 50/95（30 层） | 0.25 | 0.31 | 0.39 | 0.44 ms |
| coronal gray / ROI+dose | 0.03 / 0.13 | 0.05 / 0.16 | 0.08 / 0.20 | 0.15 / 0.24 ms |
| sagittal gray / ROI+dose | 0.05 / 0.16 | 0.08 / 0.20 | 0.12 / 0.27 | 0.14 / 0.32 ms |
| BGRA 展开（256² → 262144B） | — | 0.028 | — | — ms |
| warm 重复同层（n=20，ROI+dose） | 0.31 | 0.35 | 0.42 | 0.48 ms |

**推断**（未实测）：512×512 按像素数 ×4 线性外推 → gray ≈ 0.2–0.5ms、ROI+dose ≈ 0.6–1.6ms；真实患者 512×512×300+ 的加载约为本 bench 的 2–4 倍（page cache 冷时更慢）。

## 归因结论

1. **core 计算不是瓶颈**：256² 切片计算亚毫秒，512² 外推仍 ~1ms 量级；BGRA 展开可忽略。
2. **miss 路径的每帧延迟主要在 UI 管线**（GPUI atlas 上传 + paint 调度），不在 core——冒烟基线 commit_to_paint p50 50ms 虽为空闲循环伪影，但方向一致：切层感知延迟 ≠ 计算耗时。
3. **加载 ~175ms**（256²×120 规模、暖 page cache）是「打开患者」的主要成分之一。
4. wgpuOpti 步骤优先级修正：步骤 1（控制面抢占）**已实现**；步骤 2（存储精简）收益有限（无四重冗余可砍，缓存已有界）；**步骤 3（wgpu 零拷贝）是消除 miss 路径每帧延迟的真正方向**——但应先以真实数据 trace 确认 miss 路径延迟构成再动工。

## 缺口与后续命令（需真实患者数据，用户执行）

```sh
# ① 真实数据时间线 trace（须正常退出才会 seal；SIGKILL 无输出）
RTVIEW_TRACE_FILE=/tmp/rtview-trace-01.jsonl ./scripts/run-gui.sh --folder <外部患者目录>
# 快速滚轮切层数十次、切换视图后退出，然后：
python3 -I scripts/trace_report.py --input /tmp/rtview-trace-01.jsonl --output /tmp/rtview-report
# 重点：enqueue_to_start p95（排队差值）、start_to_compute_done p95（真实 compute）、
#       superseded/pending_dropped 占比（无效计算率）、commit_to_paint（帧调度）

# ② CPU 热点（samply 未安装；release-prof profile 已就绪，发布二进制不受影响）
brew install samply
cargo build -p rtview-desktop --profile release-prof --locked
samply record --target/release-prof/rtview-desktop -- --folder <数据>   # 录 10s 快速切层

# ③ VRAM：wgpu 管线落地后再测（MTL_HUD_ENABLED=1）；dhat-rs 未集成
```

## 限制

- 全部为合成数据，**非患者验收**；bench 不含 UI 管线（atlas 上传 / paint / frame callback）；page cache 为暖态；512² 为外推。
- 剂量网格与 CT 同尺寸（真实剂量网格常更小，dose 采样成本会被高估）；ROI 仅 1 个 4 点轮廓（轮廓投影成本低估）。
- 冒烟 commit_to_paint 50ms 为空闲循环伪影，不代表交互值。

## 本轮代码改动

- `Cargo.toml`：新增 `[profile.release-prof]`（inherits release，debug=2，strip=false，供 samply 符号化；`release` profile 与发布产物不变）。
- 未提交 /tmp 产物；未引入患者数据或路径。