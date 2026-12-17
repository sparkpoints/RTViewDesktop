# SFRT 生成轮廓功能 · 实施计划与进度

> 规格书：[`SFRT_MIGRATION_RUST.md`](../SFRT_MIGRATION_RUST.md)
> 分支：`feat/sfrt`
> 本文档由 plan 文件落地而来，并随实现进度更新「已做 / 待做」。
> 最后更新：2026-12-17

## 背景与目标
`SFRT_MIGRATION_RUST.md` 是把 Python SFRT（立体分次放疗）顶点/轮廓生成算法迁到本 Rust+GPUI DICOM-RT viewer 的规格书。本分支实现**确定性子集**并打通完整链路：

- 算法：`SCP`/`AC`/`HCP`（§4.1-4.3）、`SCART/STV`（§5）、`SFRTtomo Tomo-Disk`（§7）
- 管线：球→每层轮廓栅格化（§8，SCP/AC/HCP 输出必需）、rings & body 后处理（§8.3）
- 落地：结果 ROI 挂会话树 + 2D/3D 自动渲染 + **RTSTRUCT DICOM 写回导出**（§10.2）+ 往返测试
- GUI：GPUI 侧栏新面板（算法下拉、参数、Create、导出）
- **第二批（已完成）**：`CVT3D`（§4.5）、`NACVT`（§6，含 SDF 几何基座）、`SFRTO(Auto)`（§4.6）；算法下拉全部启用。

## 关键设计决策

### 1. 新 crate：`sfrt-core`（纯计算，无 GUI）
- 加为 workspace 第 3 个成员（根 `Cargo.toml` `members` 追加）。
- **依赖 `rtview-core`**（复用 `DicomRoi`/`RoiContour`/`CoreError`/`StudySession` 等）；`rtview-core` 本身无 GUI 依赖，故无环。
- **几何基座：mask 基（bool mask + 自实现 marching squares / 距离场 / 扫描线填充），不依赖外部多边形布尔库。**
  - ⚠️ 修正：原计划假设 `spade = "2.15"` 为 shapely 等价（buffer/union/contains/area），实测 `spade` 是 **Delaunay 三角剖分库**，无多边形布尔/距离 API。因此移除 spade，全部几何改 mask 基（0.5/1.0mm 网格）。
- 依赖 `rayon = "1.10"`（已在 Cargo.lock）：per-slice 栅格化并行。
- 依赖 `dicom = "0.9.1"`（与 rtview-core 同版本，供 RTSTRUCT 写回）。
- 第一批**不引入** `rand`（确定性子集无随机源）；不引 `ndarray`。第二批引入 `rand = "0.8"`（CVT3D/NACVT/SFRTO 随机源，固定 seed 保证确定性）。

### 2. 模块布局（`sfrt-core/src/`）
```
lib.rs            # SfRtAlgorithm / SfRtRequest / SfRtResult / 公共 API 再导出
geometry/layers.rs# RoiLayers: BTreeMap<i32, mask>（z 键=round(z*100)）+ 扫描线填充/距离场
lattice/scp_ac_hcp.rs # SCP/AC/HCP 点生成 + rotate_point(§4.4)
scart/stv.rs          # 固定 margin + 体积百分比二分(§5)
tomo/slab.rs          # Tomo-Disk(§7)
contour/mod.rs        # 共享 mask→contours（marching squares + 拼接 + Douglas-Peucker）
contour/rasterize.rs  # 球→每层轮廓(§8)
contour/rings.rs      # rings & body(§8.3)
output/rtstruct.rs    # RTSTRUCT DICOM 写回(§10.2)
tests/rtstruct_roundtrip.rs
```
第二批新增：`geometry/sdf.rs`（SDF 网格）、`lattice/cvt.rs`（CVT3D）、`nacvt/`（NACVT）、`sfrto/`（SFRTO 优化器）。

### 3. 输入适配
- `RoiLayers::from_contours(&[Vec<[f64;3]>])`：按轮廓点 z 分组（`round(z*100) as i32`），同层多轮廓 mask OR 合并。
- CT 层 z 列表、origin/spacing 由 UI 从 `DicomData` 取出，经 `SfRtRequest` 传入（sfrt-core 直接工作于患者坐标 LPS，不做 I2C）。

### 4. 输出 → `DicomRoi`
- `SfRtResult::to_dicom_rois(base_name, next_number)`：f32 LPS 三元组、每 contour ≥4 点、命名 `{base}_sfrt_{r}_{d}` / `_body` / `_ring`。
- 颜色由 UI 提交时按调色板赋值。

### 5. RTSTRUCT 写回
- `sfrt-core/output/rtstruct.rs`：`write_rtstruct(&DicomData, &[DicomRoi], &Path) -> Result<(), CoreError>`。
- 最小合法 RTSTRUCT：FileMeta（SOP class `1.2.840.10008.5.1.4.1.1.481.3`、新 SOPInstanceUID、隐式 VR 小端）+ patient + `StructureSetLabel/UID` + `RTReferencedStudySequence→RTReferencedSeriesSequence(series_uid)→ContourImageSequence(全 CT SOP UID)` + `StructureSetROISequence` + `ROIContourSequence`（`CLOSED_PLANAR`、`ContourData`、`NumberOfContourPoints`、每层引用对应 CT SOP UID）。
- **给 `DicomData` 补两个字段**（rust-core 小增量）：`study_instance_uid: String`、`sop_instance_uids_ordered: Vec<String>`（z 升序，写回器 z→SOP 映射）。

### 6. UI 接线（rust-ui）
- `workspace.rs`：`SidebarTab` 加 `Sfrt`，`ALL` 表加 `("sidebar-sfrt", "SFRT")`；加 `has_sfrt()` 门控（需已加载 ROI）。
- `app.rs`：
  - `TaskKind::Sfrt` → **lane 10**；`CpuPool::new(10,3)`→`(11,3)`、`RequestTracker::with_trace(10,..)`→`(11,..)`，补 `lane()`/`label()`/`task_failed` match 分支。
  - `Event::SfrtDone(ticket, Result<SfrtUiResult, CoreError>)`；drain 循环照 `Event::Loaded` 用 `requests.is_current(10, &ticket)` 守卫。
  - 面板 `fn sfrt_panel(&self, cx)`，克隆 `dose_levels`（app.rs:4114）为模板：目标 ROI 下拉、算法下拉（SCP/AC/HCP/SCART/Tomo-Disk 可用，CVT3D/NACVT/Auto 置灰）、数值 `Input`（R、D、SCART 模式/值、Tomo R/D/ratio、rings 开关）、Create 按钮 → 构建 `SfrtRequest` → submit 到 Sfrt lane → 后台 `sfrt_core::run` → `Event::SfrtDone`。
  - 结果落地：`session.add_rois(rois)` → 重建 `self.rois`（保既有颜色/可见性，新 ROI 默认 `visible=[true,false,false]`、按调色板取色）→ `patient_tree` 置 `None` 懒重建 → `request_slices()` 2D 自动渲染 → 状态栏写统计（N、体积比、耗时）。
  - **导出 RTSTRUCT**：面板按钮 → 仿 `begin_export`（app.rs:2198）`prompt_for_new_path` → durable lane 调 `sfrt_core::write_rtstruct`（当前 `DicomData` + 全 `rois`）→ 状态栏结果。
- `rust-core/session.rs` 新增 `StudySession::add_rois(&mut self, rois: Vec<DicomRoi>) -> Result<Arc<DicomData>>`（克隆数据→续编号→新 content_revision `runtime:sfrt:{n}`→registry insert→换 `self.data`）。
- `lang.rs`：`TEXT` 表追加 SFRT 面板字符串（中文+英文）。
- `menus.rs`：本批不加导出菜单，面板按钮已够。

---

## 进度跟踪

### ✅ 已做
| 项 | 文件 | 说明 |
|---|---|---|
| workspace 接入 | `Cargo.toml` | members 追加 `sfrt-core` |
| crate 骨架 | `sfrt-core/Cargo.toml`、`src/lib.rs` | 依赖 rtview-core/dicom/rayon；公共 API、`SfRtAlgorithm`、`run()` 分发、`to_dicom_rois`、stats |
| 几何基座（mask 基） | `src/geometry/layers.rs` | `RoiLayers`：z 分组、扫描线填充、距离场、面积/体积/erosion/bounds/contains |
| Lattice | `src/lattice/scp_ac_hcp.rs` | SCP/AC/HCP 点生成 + `rotate_point`，并行过滤 |
| SCART | `src/scart/stv.rs` | 固定 margin + 体积百分比二分 |
| Tomo-Disk | `src/tomo/slab.rs` | 每层圆盘 + 面积预算缩放 |
| 共享轮廓管线 | `src/contour/mod.rs` | marching squares 16-case + 折线拼接 + Douglas-Peucker + 闭合≥4点 |
| 球→每层轮廓 | `src/contour/rasterize.rs` | 0.5mm 网格画圆盘，clip 与 ROI 求交 |
| rings & body | `src/contour/rings.rs` | body=GTV−球；rings=距离场等值环（BFS） |
| RTSTRUCT 写回 | `src/output/rtstruct.rs` | 最小合法 RTSTRUCT + z→SOP 映射 |
| 往返测试 | `sfrt-core/tests/rtstruct_roundtrip.rs` | demo+匹配 CT→写回→`StudySession::load` 回读断言 |
| `DicomData` 两字段 | `rust-core/src/dicom_parser.rs` | `study_instance_uid`、`sop_instance_uids_ordered`（排序后填充）+ `ImageSliceMetadata` 捕获 study uid |
| `add_rois` | `rust-core/src/session.rs` | 续编号 + 新 revision + registry；demo 同步填充新字段 |
| UI 侧栏页签 | `rust-ui/src/workspace.rs` | `SidebarTab::Sfrt` + `ALL` 表接入 |
| UI 面板/任务/事件 | `rust-ui/src/app.rs` | TaskKind::Sfrt→lane 10、CpuPool(11)、RequestTracker(11)、Event::SfrtDone、`sfrt_panel`、Create、导出、结果落地 |
| SFRT 面板精修 | `rust-ui/src/app.rs` | 算法下拉 8 项（CVT3D/NACVT/SFRTO 置灰）、紧凑换行参数网格、数据未就绪禁用而非坍缩、`sfrt_param_cell`/`sfrt_algorithm_label`/`sfrt_interactive` |
| 文案 | `rust-ui/src/lang.rs` | `sfrt_done`/`sfrt_failed` 格式化串（cn/en） |
| 依赖接入 | `rust-ui/Cargo.toml`、`Cargo.lock` | `sfrt-core = { path = "../sfrt-core" }` |
| 第二批：SDF 几何基座 | `src/geometry/sdf.rs`、`src/geometry/layers.rs` | 两遍 26 邻域 chamfer EDT + 三线性采样；`dilate`/`close` 形态学运算 |
| 第二批：CVT3D | `src/lattice/cvt.rs` | 质心 Voronoi：种子采样 + 密度云 + K-Means + 贪心去重（不侵蚀，§4.5） |
| 第二批：NACVT | `src/nacvt/mod.rs` | §6 物理自适应：体积分档 → R_opt 推导 → 主循环 → L1 四闸门 → L2 fringe → CQS |
| 第二批：SFRTO | `src/sfrto/mod.rs` | §4.6 R/D 网格 + 蒙特卡洛位姿搜索（N 按 D 缓存）→ HCP 最优位姿生成 |
| 第二批：run()/UI 接线 | `src/lib.rs`、`rust-ui/src/app.rs` | 3 个新枚举变体 + 下拉 3/4/5 启用 + 共用开关组 `sfrt_sphere_controls` + NACVT 目标体积比（留空自适应） |
| 第二批：测试 | `sfrt-core` 单测 25 项、`rust-ui/src/app_tests.rs` | CVT3D 全链路桌面测试 `sfrt_cvt3d_lands_generated_roi_through_task_pipeline` |

### ⏳ 进行中
（无——sfrt-core 编译与单测已收敛，UI 接线与面板精修完成。）

### 🕓 待做
| 项 | 说明 |
|---|---|
| 手动验证 | `--demo` 与 `testDatas/` 患者过 SCP/SCART/Tomo/CVT3D/NACVT/SFRTO，查 2D/3D/导出回读（需活动显示环境） |
| Python 逐值比对 | 拿到 Python 输出后补 golden-test（§9.3 容差：buffer 采样 1-2mm 级球数差） |
| 合并主干 | feat/sfrt → main（待手动验证后） |

## 验证命令
```bash
cargo check -p sfrt-core --locked
cargo test  -p sfrt-core --locked
cargo test  -p rtview-core --locked
cargo check -p rtview-desktop --locked
cargo test  -p rtview-desktop --locked
# 手动：cargo run -p rtview-desktop -- --demo（及 --folder testDatas/<patient>）
```

## 风险
1. **无 Python 参考** → 无 golden 基准；mask 栅格化与 buffer 采样在真实数据上可能有 1-2mm 级球数差，测试容差放宽，第二批拿到 Python 输出再补逐值比对。
2. **spade 语义误判**：已改 mask 基；erosion/intersection 用距离场 + mask AND 近似，精度受 1mm 网格限制（可接受，与 spec §8 栅格化一致）。
3. RTSTRUCT 严格性：`ContourData` 小数位、`NumberOfContourPoints` 一致性、每层 CT SOP UID 与 z 严格对应 → 往返测试覆盖自读。
4. `DicomData` 加字段触及 demo 与解析组装点，需同步改 `session.rs::demo()`（已完成）。
