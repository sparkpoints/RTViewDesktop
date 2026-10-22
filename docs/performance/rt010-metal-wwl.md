# RT-010：独立 Metal 轴位 WW/WL PoC

## 范围与结论

2026-10-18 完成独立、显式 feature 启用的 CT 轴位 WW/WL 受控 readback 工程实验。默认 Desktop 仍使用原 CPU/GPUI 路径，不改变 core 切片、DVH、几何或医学统计算法。本轮未接入桌面请求链路，未实现 RTDOSE overlay、自定义 LUT 或三正交 MPR。

严格 Metal 模式与显式 CPU fallback 均通过有限 synthetic 对照，最大通道差为 0。小图的同步/readback 成本高于 CPU，大图在本次窗口内较快；尚无包含 GPUI atlas 上传、UI 调度和真实 present 的净收益证据，不默认启用 GPU 显示。RT-010 的独立工程 PoC 已完成，完整 UI/GPU 生命周期及真实操作验收仍开放。

## 实现与失效边界

- `rust-ui/Cargo.toml` 默认 feature 为空，`metal-poc` 显式启用 macOS 可选的 `metal = 0.33.0`、`objc = 0.2`；example 也要求该 feature。根 `Cargo.lock` 纳入依赖变化，未升级 GPUI。
- `rust-ui/src/metal_poc/mod.rs` 仅持有一片 `R16Sint` CT texture 和一个 shared RGBA 输出 buffer。CT 像素沿用 core 已解码的 `i16`，shader 按 core 的 `center ± width/2` 与截断/饱和转换生成灰度，不再次应用 rescale。
- 驻留 key 为 CT content revision、宽、高和片号；WW/WL 只更新 uniform，不重复上传。片号、尺寸或内容 revision 改变时，前一 command 已同步完成，再退役旧片并上传新片；`retire()` 显式清空驻留资源。
- 单边上限 8192，texture + output 名义 payload 上限 64 MiB。该预算不含 CPU 体积、临时上传平面、返回的 `Vec`、驱动开销或 GPUI atlas，不是进程或实际显存上限；不使用 full volume 驻留。
- 每次 command 提交后等待完成，核对 `Completed` 后才复制 shared 输出；所有 render 调用由 `&mut self` 串行访问。此同步接口不得直接用于 UI paint 或主线程任务。
- GPU 不可用、非统一内存、资源/管线/command 失败走权威 `compute_slice` CPU fallback；GPU 执行失败后本 renderer 停用 GPU，后续继续 CPU。预算/尺寸超限退役当前片后按次 fallback。非法窗位、越界片号、无效 shape 或空 CT revision 返回错误，不伪造图像。
- CPU fallback 不请求 ROI 或剂量轮廓，仅对照 CT 灰度 RGBA。现有 Desktop 的轮廓/剂量绘制未被替换。

## GPUI 接口核查

实际锁定 `gpui-kit 0.7.3` 与 `gpui-pre 0.3.9`，未升级 renderer。下表路径相对于 Cargo registry 内对应版本的包源码；升级后需重新核查。

| 源码位置 | 可确认的接口与限制 |
|---|---|
| `gpui-pre-0.3.9/src/assets.rs:43`、`:61`、`:72`；`src/window.rs:5053`、`:5077` | `RenderImage` 保存 CPU `image::Frame`，`paint_image` 接收 `Arc<RenderImage>` 并把像素字节交给 atlas，没有外部 Metal texture 导入入口。 |
| `gpui-pre-apple-0.3.9/src/metal_atlas.rs:28`、`:229` | atlas 的 texture 接口为 `pub(crate)`，上传经 `replace_region`。 |
| `gpui-pre-0.3.9/src/elements/surface.rs:13`、`:35`；`src/window.rs:5155` | macOS/iOS 有公开的 `CFRetained<CVPixelBuffer>` surface 绘制入口。 |
| `gpui-pre-apple-0.3.9/src/metal_renderer.rs:1219`、`:1245`、`:1246`；`src/shaders.metal:884` | surface renderer 硬断言 full-range 双平面 420 YCbCr，取 R8 Y 与 RG8 CbCr 平面并使用固定颜色转换及线性采样；不能直接传入 BGRA/RGBA buffer、R16Sint CT 或任意 Metal texture。 |
| `gpui-pre-0.3.9/src/app.rs:927`、`:2293`；`src/executor.rs:103` | App 构造要求主线程，`App::spawn` 仍在主线程执行，后台执行器要求 `Send`。当前 objc2 绑定的 `CFRetained<CVPixelBuffer>` 不能直接跨 worker channel 发送。 |
| `gpui-pre-0.3.9/src/window.rs:5175`；`src/app.rs:3103` | `drop_image` 仅移除 atlas keys，不等待 GPU，也不证明显存已释放。 |
| `gpui-pre-0.3.9/src/window.rs:1866`、`:1898`、`:1899` | next-frame callback 在下一次 draw/present 之前运行，不能作为 GPU fence。重绘接口不等于 completion 接口。 |
| `gpui-pre-apple-0.3.9/src/metal_renderer.rs:525`、`:530`、`:575`；`gpui-pre-0.3.9/src/window.rs:1220`、`:3604`；`src/platform.rs:1193` | present/completion 属内部 renderer，既有窗口未公开外部 texture、command completion 或请求级 presented 回调。 |

CoreVideo 跨线程限制可追溯到 `objc2-core-video-0.3.2/src/generated/CVPixelBuffer.rs:544` → `CVImageBuffer.rs:431` → `CVBuffer.rs:65` 的类型定义及 `objc2-core-foundation-0.3.2/src/retained.rs:420`、`:426` 的 Send/Sync 条件。surface 导入产生的 `CVMetalTexture` 为局部对象，而 `objc2-core-video-0.3.2/src/generated/CVMetalTexture.rs:15` 要求使用期间保留它；当前源码不能证明应用侧 buffer 跨帧重写/池化安全。

可使用公开接口的后续桥接是 `Frame.rgba → image::Frame → RenderImage → paint_image`。GPUI 图像字节约定为 BGRA，本轮灰度各通道相同，扩展彩色时须显式转换。需要测量 GPU compute、同步 readback、拥有型像素复制及 GPUI atlas 再上传的完整成本。

若接入 Desktop，应由单个后台 owner 串行持有 renderer，使用有界排队和 latest-only 请求；返回完成后的拥有型像素，在 UI 接纳点继续沿用 `rust-ui/src/tasks.rs` 的 generation/revision/cancel 校验。研究变化、取消/关闭和失败必须定义退役与过期结果拒收，GPUI 图像沿既有窗口级 atlas 退役边界处理。当前同步 PoC API 没有请求取消参数，不能据本轮实验认定 UI 集成已完成。

## 复现与必要检查

从仓库根目录先构建，再直接运行产物，编译不计入样本：

```bash
cargo test -p rtview-desktop --features metal-poc --lib metal_poc::tests --locked
cargo check -p rtview-desktop --all-targets --features metal-poc --locked
cargo check -p rtview-desktop --lib --no-default-features --locked
cargo build -p rtview-desktop --example metal_wwl --features metal-poc --release --locked
./target/release/examples/metal_wwl --require-metal
./target/release/examples/metal_wwl --cpu-only
```

不传参数允许自动 fallback，不能单凭成功退出证明执行了 GPU。`--require-metal` 要求 Metal 后端，设备不可用时非零退出；`--cpu-only` 在不初始化 Metal 的情况下强制 CPU。采样过程中后端改变会失败，防止把 CPU 样本混记为 GPU。其他参数返回 usage 和非零状态。

本次实际结果：

- 定向单测 2 passed / 0 failed，覆盖显式 fallback、非法窗位/非有限值、片号越界、shape/身份错误及尺寸上限回退。
- 上述两个 `cargo check`、release 构建通过。`cargo clippy -p rtview-desktop --example metal_wwl --features metal-poc --locked` 通过，PoC 模块和 example 无诊断；core/UI 其他文件的既有告警及依赖 `block 0.1.6` 的 future-incompatibility 提示保留。PoC 两个 Rust 文件的 `rustfmt --check --edition 2024` 和 `git diff --check` 通过。
- Metal 严格模式与 CPU-only 均完成。每种尺寸用相同 synthetic 两片体积，七组窗位预热后各 35 次采样，CPU 与 renderer 交替测量顺序，nearest-rank p50/p95。普通色值容差预先固定为每通道 ≤1，本次最大差为 0；额外验证极端有限窗位、非线程组整数倍 7×5、片号/revision 失效及显式退役。
- 每种尺寸窗位变化期间 Metal 仅上传一次；换片和改 revision 分别额外上传一次。退役后名义驻留 payload 为 0；CPU-only 上传数和驻留 payload 始终为 0。

本次最终严格模式的有限窗口摘要，单位 ms：

| 片尺寸 | Metal render p50 / p95 | CPU RGBA p50 / p95 | 首次上传+render | texture+output payload |
|---|---:|---:|---:|---:|
| 64×64 | 0.185 / 0.342 | 0.004 / 0.005 | 2.335 | 24,576 bytes |
| 256×256 | 0.346 / 0.386 | 0.066 / 0.070 | 0.462 | 393,216 bytes |
| 1024×1024 | 0.605 / 0.771 | 1.058 / 1.158 | 2.308 | 6,291,456 bytes |

构建为本地 dirty 工作树、release、`metal-poc`，工具链 `rustc 1.98.1`；本次 Metal 初始化单列为 148.695 ms。输入完全合成，无患者数据。最终 Metal 与 CPU-only 检查同期启动，存在进程间争用的可能；这些数字只记录本次工程观察，不是稳定性能承诺。

`render_call` 包括方法校验/驻留查询、编码、提交、等待与返回像素复制；首次调用另含 CT 上传/输出分配。CPU 对照调用同 core `compute_slice`，并扩展灰度为 RGBA。二者均不经过 Desktop SliceCache，未测 CPU/RSS、实际 GPU residency、GPUI atlas 上传、输入事件到 UI 接纳或屏幕 present；`present` 和 `gpu_residency` 均明确为 null。原始运行输出保留在仓库外的本次会话临时日志。

## 开放验收项

1. 默认 UI 接入前完成有界后台请求、取消/过期拒收、源切换/关闭与图像退役回归；测量含 atlas 再上传的端到端成本，证明实际操作收益。
2. GPU completion 与屏幕 present 的请求关联、真实驻留量及跨窗口/压力下退役需要独立证据；同步 readback 完成不能代替这些验收。
3. 本轮 fallback 验证为显式 CPU/预算路径，未注入真实设备丢失或 command 执行故障；非 macOS/非统一内存硬件未实测。
4. RD overlay、空间采样、归一化与三视图 MPR另行推进，继续复用 core 几何语义与 CPU fallback；患者、独立医学参考、专家容差及真实硬件 QA 未完成。
