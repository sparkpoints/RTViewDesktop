在目标硬件配置相对充裕（如 32GB+ RAM、8GB+ 独立显存或 Apple Silicon Pro/Max）的前提下，我们不需要为极端低配机做妥协，但**不能采用“无脑全量常驻 + 全转 `f32`”的粗放式写法**——在多序列对比或 1024×1024 高清 CT 下，粗放写法会瞬间吃光数 GB 显存和内存，且依然解决不了“晚到”延迟。

下面的方案围绕**“极致交互性能（120Hz）与紧凑存储占用（RAM/VRAM 减半且无冗余副本）的黄金折中”**展开，严格分为**检测方案**与**优化方案**两部分。

---

## 第一部分：检测方案（定位“晚到”延迟与资源膨胀点）

在优化之前，先通过 3 个维度的精确测量，把当前的延迟归因和内存分布彻底量化。

### 1. 异步链路与“晚到”时间线检测（`tracing` + `tracing-tracy`）
火焰图无法解释“任务为什么晚到”，必须在关键调度边界打点，通过 **Tracy Profiler** 观察时间线：
* **埋点位置**：
  1. `ui_scroll_event`（滚轮触发时刻，记录目标 `slice_idx`）
  2. `task_dispatch`（进入后台线程池的时刻）
  3. `slice_compute`（解码 / 调窗 / Dose 插值耗时）
  4. `texture_upload`（生成或上传 GPU 纹理耗时）
  5. `gpui_paint_present`（主线程 `cx.notify()` 到这一帧渲染结束）
* **重点排查指标**：
  * **排队差值**（`2 - 1`）：是否大量旧层面任务堵死了线程池？
  * **无效计算率**：快速滚轮跳过 30 层时，这 30 个中间层是否依然跑完了 `slice_compute`？
  * **误占主线程**：`gpui_paint_present` 内是否夹杂了像素运算或重度 `PathBuilder` 构建？

### 2. CPU 热点与 GPUI 帧预算检测（`samply` + `gpui::profiler`）
* **CPU 采样（`samply`）**：
  * 在 `Cargo.toml` 开启 `[profile.release] debug = true`，运行 `samply record` 录制 10 秒快速切层与调窗。
  * **量化拆解**：统计 `DICOM 解压`、`WL/WW 映射`、`RT Dose 重采样`、`BGRA 通道转换`、`PathBuilder 几何构建` 各自占用的 CPU 百分比。
* **主线程帧预算（`gpui::profiler`）**：
  * 检查前台执行器（`ForegroundExecutor`）是否存在单次执行超过 `8.3ms`（120Hz）或 `16.6ms`（60Hz）的阻塞任务。

### 3. 存储与显存（RAM / VRAM）冗余检测
* **GPU 帧剖析**：macOS 启动时加 `MTL_HUD_ENABLED=1`；Windows 使用 **RenderDoc** 或 **PIX** 抓帧。
  * 核查每次切层触发了多少 MB 的纹理上传、Sprite Atlas 是否在不断扩张（未调 `drop_image` 导致的显存泄漏）。
* **内存/显存画像（`dhat-rs` + 系统监控）**：
  * 加载一套典型病例（如 512×512×600 CT + RT Dose + RT Struct），记录：
    * 静态驻留 RAM（是否存在 `原始压缩字节 + i16体数据 + f32副本 + BGRA切片缓存` 四重冗余？）。
    * 切换 1,000 次层面后的峰值 RAM 与 VRAM 增量。

---

## 第二部分：性能与存储消耗折中的优化方案

### 核心折中架构设计原则
1. **2 字节紧凑格式贯穿全程**：CT 原始数据在内存与显存中均保持 **16-bit 紧凑存储（2 Bytes/体素）**，绝不提前转 `f32`（直接省下 50% RAM、50% VRAM 和 50% PCIe 上传带宽）。
2. **消除 RAM 与 VRAM 双重冗余**：活跃序列上传至 `wgpu` 显存后，释放内存中的非压缩体数据副本（或仅保留轻量化磁盘/压缩按需读取句柄），避免同一份大数组同时占两份空间。
3. **控制面零堆积**：哪怕算力再强，也必须用“最新优先”机制消灭队列积压。

---

### 优化步骤 1：控制面防堆积（零存储成本，立竿见影消“晚到”）

1. **任务覆盖取消 + `AtomicU64` 代际号抢占**：
   * 耗时任务严禁放在 `cx.spawn`（前台线程），全部放入 `cx.background_executor()` / `rayon`。
   * View 持有一个 `pending_task: Option<Task<()>>`，新切层请求直接覆盖旧 `Task`（触发自动 Drop 取消）。
   * 配合 `generation: Arc<AtomicU64>`，在后台计算与提交 `cx.notify()` 前二次比对代际号，确保**任何过期层面绝不会覆盖或阻塞当前层面**。
2. **同帧输入合并（Scroll Coalescing）**：
   * 高刷鼠标/触控板在一帧内可能触发多次微小的滚轮事件，仅在事件累计后按当前 VSync 周期提取最终目标 `slice_idx` 进行一次渲染更新。

*(接上文「优化步骤 2」继续)*

---

### 优化步骤 2：存储与索引精简（砍掉冗余，空间降半、速度翻倍）

在算力充足的机器上，内存与显存膨胀通常来源于**“格式膨胀（16-bit 转 `f32`）”**与**“多副本冗余（磁盘原始流 + 内存数组 + 显存纹理 + CPU BGRA 切片缓存）”**。

1. **体数据 16-bit 全程紧凑化（节省 50% 存储与带宽）**：
   * **CT 体数据**：保持原始 2 字节存储（`(hu_i16 as u16) ^ 0x8000` 转为无符号 16-bit），直接用于上传 GPU，**不在内存中提前转成 `f32`（4 字节）**。对于 512×512×600 的 CT 序列，体数据仅占 **300MB**（而非 `f32` 的 600MB）。
   * **RT Dose 网格**：同样保留原始 DICOM `PixelData`（通常为 `u16` 或 `u32`）配合 `DoseGridScaling` 系数，不预先在 CPU 展开为全量 `f32` 剂量立方体。
2. **消除 RAM 与 VRAM 双重常驻（单副本原则）**：
   * 一旦激活序列的体数据上传至 `wgpu` 显存的 `Texture3D`，**立即释放内存中庞大的原始体数据 `Vec<u16>`**（仅保留轻量元数据，以及必要时通过 `memmap2` 映射本地已解码的临时紧凑缓存文件用于 CPU 单点 HU 查询或重新上传）。
   * **彻底移除纯 CPU 时代的 BGRA 切片图片缓存（`HashMap<usize, Arc<RenderImage>>`）**：由于 GPU 实时合成只需 < 0.5ms，不再需要把上百张解码后的 RGBA/BGRA 切片缓存在内存或 Sprite Atlas 中，直接省去数百 MB 内存与纹理图集开销。
3. **RT Struct 空间索引与无损视觉抽稀**：
   * 加载 RT Struct 时，将浮点 Z 坐标量化为整数键（如精确到 0.01mm：`round(z * 100.0) as i32`），建立 `BTreeMap<i32, Vec<ContourRef>>`，切层时 $O(\log N)$ 获取本层轮廓集合。
   * 对轮廓点集应用轻量 **Ramer-Douglas-Peucker 抽稀**（容差设为 0.2mm 或 0.25 物理像素），在肉眼完全无差的前提下减少 40%~70% 的顶点数，显著压缩内存并加快 `PathBuilder` 构建速度。
4. **多序列有界显存池（Active + Warm LRU）**：
   * 当用户打开多个对比序列（如 Planning CT + CBCT + PET/MRI）时，用 LRU 显存池管理 `Texture3D` 实例（例如设置上限为 2GB~3GB 或 4 套活跃体数据）。序列被淘汰时立即调用 `texture.destroy()` 归还显存，做到**多病例切换不膨胀、切换回最近序列依然秒开**。

---

### 优化步骤 3：`wgpu` + GPUI 混合渲染管线（零中间缓冲实时合成）

高配硬件下，利用 `wgpu` 的硬件纹理能力实现**“静态体纹理只传一次 + 交互时零像素搬运”**：

1. **显存纹理格式折中：`R16Unorm` 替代 `R32Float`**：
   * 高配置显卡（Apple Silicon 及主流独立显卡）均支持 `wgpu::Features::TEXTURE_FORMAT_16BIT_NORM`。
   * 将 16-bit CT 上传为 **`R16Unorm` `Texture3D`**（仅 2 Bytes/体素）：它既支持 **GPU 硬件三线性插值**（MPR 斜切丝滑无锯齿），又在 Shader 内通过 `let raw = sample * 65535.0 - 32768.0;` 无损还原全部 16-bit HU 精度，同时显存和 PCIe 上传耗时直接比 `R32Float` 减半。
   * RT Dose 网格体量通常远小于 CT（如 128×128×128），直接上传为 `R32Float` 或 `R16Unorm` 3D 纹理即可（仅占几 MB 到十几 MB）。
2. **单 Pass Fragment Shader 完成全流程融合**：
   ```wgsl
   // 核心思路：零 CPU 像素遍历，切层/调窗/MPR 仅修改 Uniform Buffer
   let raw_ct = textureSample(ct_tex_3d, linear_sampler, uvw_ct).r * 65535.0 - 32768.0;
   let hu = raw_ct * u.rescale_slope + u.rescale_intercept;
   let gray = clamp((hu - (u.wc - 0.5 * u.ww)) / u.ww, 0.0, 1.0);

   // 仿射矩阵将当前 CT 体素坐标映射到 Dose 3D 空间
   let uvw_dose = (u.ct_to_dose_mat * vec4<f32>(uvw_ct, 1.0)).xyz;
   var final_rgb = vec3<f32>(gray);

   if (all(uvw_dose >= vec3(0.0)) && all(uvw_dose <= vec3(1.0))) {
       let dose_gy = textureSample(dose_tex_3d, linear_sampler, uvw_dose).r * u.dose_scaling;
       if (dose_gy >= u.dose_threshold) {
           let norm_d = clamp(dose_gy / u.dose_max, 0.0, 1.0);
           let dose_rgb = textureSample(colormap_lut, linear_sampler, norm_d).rgb;
           final_rgb = mix(final_rgb, dose_rgb, u.dose_alpha);
           // 可在此顺便利用 fwidth(dose_gy) 叠加抗锯齿等剂量线 (Isodose)
       }
   }
   ```
   * **收益**：无论是高速滚轮切层、实时 4 视口联动调窗，还是任意斜切 MPR 重建，CPU 端每次交互**只需写入不足 256 字节的 Uniform Buffer**，帧耗时压至 `< 1ms`。
3. **GPUI 零拷贝合成与 RT Struct 同步对齐**：
   * **底层像素合成进 GPUI**：
     * **macOS**：`wgpu` 底层运行于 Metal，渲染至基于 `IOSurface` 的纹理，包装为 `CVPixelBuffer` 直接喂给 GPUI 原生的 `gpui::surface(...)`，实现完全零拷贝合成。
     * **Windows / Linux**：采用 GPUI 的 `ExternalCompositor` 共享纹理机制（或使用全平台统一 `wgpu` 后端的 `wgpui` `WgpuSurface` 原语；若暂时保持主线 GPUI 不改源码，可在视口区用独立子 HWND/Subsurface 承载 `wgpu` SwapChain）。
   * **上层矢量叠加以实现零漂移**：RT Struct 轮廓、测量工具与文字标注继续由 GPUI 的 `canvas()`（`PathBuilder`）绘制于视口上方。**关键约束**：在同一帧渲染触发时，把当前视图的 `ViewportTransform`（平移、缩放、旋转角）同步送给 `wgpu` Uniform 与 GPUI `paint` 阶段，彻底杜绝拖拽缩放时“轮廓慢半拍漂移”的视觉割裂。

---

### 优化步骤 4：三种方案的效果与资源折中对照

| 评估维度 | 原纯 CPU + 全量缓存思路 | 粗放全 `f32` `wgpu` 方案 | **本折中方案（16-bit 紧凑 + 零中间缓存 + 控制面抢占）** |
| :--- | :--- | :--- | :--- |
| **切层延迟（含 Dose 融合）** | 15 ~ 60ms+（易堆积“晚到”） | < 2ms | **< 2ms（零堆积、绝无“晚到”）** |
| **4 视口联动调窗 / 斜切 MPR** | 10 ~ 25 FPS（CPU 瓶颈） | 120 FPS | **120 FPS（仅改 256B Uniform）** |
| **单套 512×512×600 CT RAM 占用** | 900MB+（原数组+切片缓存） | 600MB（若内存未释放） | **< 50MB**（上传即释放/仅留轻量化索引） |
| **单套 512×512×600 CT VRAM 占用** | 300MB+（Atlas 切片膨胀） | 600MB+（`R32Float`） | **~300MB（`R16Unorm` 减半且无图集冗余）** |
| **多病例连续切换稳定性** | Atlas 易持续增长 | 容易突破多序列显存 | **有界 LRU + `destroy()` 严格封顶** |

### 推荐执行顺序
1. **Day 1~2**：按「检测方案」跑完 `tracing-tracy` + `samply` + `dhat-rs`，锁定当前“晚到”占比与内存冗余副本来源。
2. **Day 3~4**：先落地 **控制面抢占取消（`Task` 覆盖 + `AtomicU64`）** 与 **RT Struct Z 轴索引/抽稀**（立刻解决“晚到”与轮廓卡顿）。
3. **Week 2~3**：切入 **`wgpu` `R16Unorm` 3D 纹理 + 单 Pass CT/Dose Shader**，拆掉 CPU BGRA 切片缓存并实现上传后释放内存副本，完成零拷贝视口合成与精度回归对齐（误差 `≤ 1` HU 灰阶）。

---

## 第三部分：优化方向更新（2026-12-18，检测后修订）

检测过程与数据见 `docs/performance/rt012-wgpuopti-detection.md`。本节按检测结论修订第二部分优先级，并明确里程碑与验证状态。

### 3.1 检测结论修订

1. **步骤 1（控制面防堆积）已实现**：`CpuPool` 每 lane 有界 pending、`RequestTracker` 代际校验，快速切层无堆积，无需重做。
2. **步骤 2（存储/索引精简）收益有限**：CT 已是 `Arc<Array3<i16>>` 单副本（2 字节/体素），无 f32 副本、无四重冗余；切片缓存已按 `ByteCache` 有界。剩余小冗余为 BGRA 4 倍展开与几何缓存 gray 副本（~1MB/层量级），收益/复杂度比不高，**降级为可选**；RT Struct Z 轴索引/抽稀同样降级为可选（当前轮廓规模非瓶颈）。
3. **步骤 3（wgpu）是消除 miss 路径每帧延迟的真正方向**：core 切片计算亚毫秒，miss 路径延迟主要在 UI 管线（atlas 上传 + paint 调度）。方向确定：GPU 纹理实时合成替代 CPU BGRA 缓存。

### 3.2 里程碑

- **M0（完成）**：独立轴位 readback POC（`rust-ui/src/wgpu_poc/`，`wgpu-poc` feature）。全链路逐字节一致、有界回退（维度/预算/设备失败均回 CPU）、驻留 slab。
- **M1（本轮完成）**：R16Unorm 3D 体驻留 + 16-bit 无损解码。
  - 输入纹理由逐层 R32Float 2D 改为 **体级 R16Unorm 3D**：显存减半（2 字节/体素），**切层零上传**（驻留键 = revision + 形状）。
  - 无损编码 `(hu as u16) ^ 0x8000`，shader `round(r * 65535) - 32768` 还原 i16 语义；窗宽窗位与 CPU `compute_slice` 逐像素一致（精度测试容差 ≤1，实测 diff 0）。
  - adapter 不支持 `TEXTURE_FORMAT_16BIT_NORM` 或体积超 512MiB 名义预算时回退 CPU，语义不变。
- **M2.1（本轮完成）**：GPU 剂量色洗单 Pass `render_wash`——剂量 3D 纹理（R32Float）驻留，shader 按 CPU 同序仿射最近邻重采样 + 七级阈值选择（阈值/百分比/可见性/颜色经 uniform 下发，复用 `isodose_color`），输出 BGRA 与 `wash::colorize(compute_slice)` 逐字节一致；无剂量网格/预算超限/设备失败回退 CPU。
- **M2.3（本轮完成）**：有界 LRU 体驻留池（MRU-first、容量 2、淘汰即 drop 纹理归还显存）；切层/换体积命中不重新上传。
- **M2.2a（本轮完成）**：零拷贝合成机制 POC（`rust-ui/src/surface.rs`，feature `surface-poc`，仅 macOS）。wgpu 无法暴露其内部 MTLTexture，显示路径改用 Metal 直接渲染：compute kernel 将 HU（device buffer，i16 2 字节/体素）经窗宽窗位映射写入 IOSurface 背衬的 BGRA8Unorm 纹理，输出 `CFRetained<CVPixelBuffer>` 可直接交给 `gpui::surface()`（编译期断言 `surface_element`），全程零 CPU 像素搬运；灰度数学与 `wwl.metal`/CPU `compute_slice` 逐字节一致（测试固化）。每次 render 新建 CVPixelBuffer，不复用。
- **M2.2b（待办）**：接入 GPUI 视口——`slice_view` 以 `gpui::surface()` 替代 atlas/BGRA 缓存路径；须双缓冲（生产者不得改写仍被上一帧 surface 元素引用的 IOSurface）；接入后 `ByteCache` 的 images 角色对 GPU 显示切片退役，geometry/wash 缓存保留。
- **M2.4（待办）**：真实患者数据 trace 验证 miss 路径延迟构成与合成后帧预算（见检测文档「缺口与后续命令」，需用户以患者数据执行）。

### 3.3 当前验证状态（2026-12-18）

- `cargo test -p rtview-desktop --features wgpu-poc --locked wgpu_poc`：6/6 通过（CPU 回退语义、有界回退、16-bit 无损往返、GPU 灰度逐字节对比、GPU 色洗逐字节对比、LRU 淘汰）。
- `cargo test -p rtview-desktop --features surface-poc --locked surface`：1/1 通过（Metal 零拷贝输出与 CPU `compute_slice` 灰度逐字节一致；16×16×2 合成体积，窗宽窗位覆盖 0/中档/255 三分支；非法输入拒绝）。
- `cargo check -p rtview-desktop --locked`（默认 feature）与 `--features wgpu-poc` 均通过。
- 精度边界：色洗仿射 shader 为 f32、CPU `compute_slice` 为 f64；恒等/轴对齐几何下逐字节一致（测试固化）；真实斜向几何在 round 边界处最近邻索引可能差 1（单像素带边差异，非系统性误差），如需严格一致可回退 CPU 重采样。
- 全部为合成数据，**非患者验收**；readback 形态（非零拷贝），VRAM 实测待 M2.2。

---

## 检测结论与方向修订（2026-12-18）

依据 `docs/performance/rt012-wgpuopti-detection.md`（合成 bench + 代码核实 + 无头冒烟）修订本文执行方向。原文保留作设计参考；以下以检测事实为准。

### 检测事实（已验证）

1. **控制面抢占已实现**：`CpuPool` 每 lane 最多 1 个 pending 任务，新请求直接替换旧任务；`RequestTracker` 以 generation + revision + cancel 做代际校验，过期结果不覆盖当前层面。**优化步骤 1 无需重做**。
2. **无「四重冗余」**：`DicomData.pixel_data` 为 `Arc<Array3<i16>>` 单副本（2 字节/体素，已紧凑）；原始压缩字节解析后即释放；不存在 f32 CT 副本。切片缓存有界（images 128MiB / geometry 64MiB / washes 32MiB）。**步骤 2 的「砍冗余」前提不成立**；真实小冗余点是 BGRA 4 倍展开与几何缓存中的 gray 副本（~1MB/层量级）。
3. **core 计算不是瓶颈**：256² 切片 gray p50 0.05–0.08ms、ROI+dose 0.16–0.44ms；512² 外推 ~1ms 量级。加载 ~175ms（256²×120 暖 page cache）是「打开患者」主要成分。
4. **「先卡后顺」= 缓存预热**：命中路径同步提交当帧；未命中才进后台队列。miss 路径的每帧延迟主要在 UI 管线（GPUI atlas 上传 + paint 调度），不在 core。

### 修订后的执行顺序

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| ~~步骤 1~~ | 控制面抢占取消 | **已实现**（`tasks.rs` / `RequestTracker`） |
| 步骤 2a | RT Struct Z 轴空间索引 | **已落地**（`rust-core`：`ContourZBounds` + `build_roi_contour_z_bounds`，`compute_slice` 按层跳过越界轮廓；等价性测试逐字节一致） |
| 步骤 2b | RDP 抽稀 / 剂量 f32→紧凑 | **搁置**：RDP 有损，医疗数据边界需用户签字；剂量网格体量小，收益有限 |
| 步骤 3a | wgpu M0 无头精度 PoC | **已完成**（`rust-ui/src/wgpu_poc`，feature `wgpu-poc`：纹理上传 → 片元着色 → 回读全链路，与 CPU gray 逐字节一致 max diff = 0；16-bit 往返单调无损测试通过） |
| 步骤 3b | M1：R16Uint 纹理 + 3D 体驻留 | **已完成**（见 3.2 M1；「上传后释放内存副本」经检测不成立——CT 已是单副本，无需释放） |
| 步骤 3c | M2：GPUI 集成路径调研 | **已完成**（gpui-fast 原生支持 `surface(CFRetained<CVPixelBuffer>)`；wgpu 无法暴露 MTLTexture → Metal 直渲路径，见下） |
| 步骤 3d | M3：零拷贝 present | **M2.2a 机制 POC 完成**（`rust-ui/src/surface.rs`）；M2.2b GPUI 视口集成待做 |

### 步骤 3 的关键事实修正

- **GPUI 渲染栈已是 wgpu 后端**：`gpui-pre-wgpu 0.3.9`（GPUI 0.7.3 依赖栈）内部即 `wgpu 29.0.4`；不存在「引入 wgpu 到 GPUI」的跨栈问题，而是**复用同一 wgpu 设备/队列**的集成问题。
- **`wgpu_atlas` 无自定义纹理注入 API**：pub 接口仅 `new/from_context/before_frame/get_texture_info/clear/handle_device_lost`，无法把外部 `Texture3D` 喂进 GPUI 渲染——RT-010「无外部纹理导入」结论仍成立。集成需要新路径：`CVPixelBuffer`/`IOSurface` surface（gpui-pre `scene.rs/window.rs/elements/surface.rs` 已有 CVPixelBuffer 处理）或独立子 surface 承载 wgpu SwapChain。
- **M0 结论**：单 Pass 片元着色（全屏三角 + uniform 参数 + Nearest 采样 R32Float 纹理）在 Apple M3 上可跑通且与 CPU 语义逐字节一致；R32Float 不支持过滤采样（BGL 须 `filterable: false`），M1 换 `R16Uint` + `R16Unorm` 采样路径时需重新验证精度（`stored * 65535.0 - 32768.0` 还原 HU）。
- **wgpu 29.0.4 已在 lock**（GPUI 栈自带），`pollster 0.4.0` 亦已在 lock；`wgpu-poc` feature 不引入新下载。

### 未解决事项

- 真实患者数据 trace（`RTVIEW_TRACE_FILE` + `trace_report.py`）与 `samply` CPU 热点仍需用户执行（需真实 DICOM 与 `brew install samply`）。
- `dhat-rs` 未集成；VRAM 实测待 wgpu 管线落地后（`MTL_HUD_ENABLED=1`）。
- 图像缓存上限 128MiB 是否上调（如 256MiB）待真实 miss 率数据后决定。
