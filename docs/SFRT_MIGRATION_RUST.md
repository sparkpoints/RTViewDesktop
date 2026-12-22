# SFRT 生成轮廓算法迁移说明（Python → Rust + GPUI）

> 本文档描述本 Python 项目中 SFRT（Spatially Fractionated Radiation Therapy）顶点/轮廓生成算法的完整实现，作为迁移到基于 **Rust + GPUI** 的 DICOM-RT viewer 的规格说明书（spec）。
>
> 目标 viewer 已实现 DICOM-RT 全部解析能力（CT、RTSTRUCT、RTPLAN、RTDOSE），本文档只覆盖 **SFRT 生成核心**：算法、数据结构、单位约定、依赖映射、移植顺序与测试策略。

---

## 1. 背景与迁移范围

### 1.1 现状（Python 端）

| 文件 | 角色 |
|---|---|
| `SFRTG.py` | 核心：Pinnacle ROI 解析、网格体素判入（`is_inside`）、Lattice 算法（SCP/AC/HCP/CVT）、球→轮廓栅格化 |
| `SFRTO.py` | 参数优化：R/D 网格搜索 + 蒙特卡洛位姿（offset/rotation）搜索 |
| `NACVT.py` | NACVT v3.0：CVT 的物理化扩展，分层 L1/L2 球策略（独立算法，与 SCART 脱钩） |
| `SFRTtomo.py` | TomoTherapy 1D-Slab 算法：Tomo-Disk（Tomo-Ring 不迁移） |
| `SFRTPSO.py` | 粒子群优化（变半径球填充），**不在本次迁移范围** |
| `adaptiveCVT.py` | 早期自适应 CVT（`AdaptiveCVT` 类），已被 NACVT 取代 |
| `main_gui.py` | PySide6 GUI：DICOM 加载（CT/RS）、算法调用、结果挂回 viewer、ring/body 生成 |
| `dicomP.py` | RTSTRUCT 解析（`DicomRTParser`）→ 每 Z 层 Shapely 多边形 |
| `batch_nacvt.py` / `batch_tomo.py` | 批量测试入口，可作为迁移的 golden-test 数据源 |

### 1.2 与 MAAS-SFRThelper 的关系

本项目的 SFRT 生成核心是对
[Varian MAAS-SFRThelper](https://github.com/Varian-MedicalAffairsAppliedSolutions/MAAS-SFRThelper)
（Eclipse ESAPI 插件，C#）的 **Python 复现 + 扩展**：

| MAAS-SFRThelper 功能 | 本项目对应实现 | 状态 |
|---|---|---|
| SphereLattice / Pattern = SCP | `SFRTG.generate_points_in_volume(algo='SCP')` | 复现 |
| SphereLattice / Pattern = AC | `SFRTG.generate_points_in_volume(algo='AC')` | 复现 |
| SphereLattice / Pattern = HCP | `SFRTG.generate_points_in_volume(algo='HCP')` | 复现 |
| SphereLattice / Pattern = CVT3D | `SFRTG.generate_points_in_volume(algo='CVT')` | 复现（Lloyd 实现不同，见 §4.3） |
| SphereLattice / Pattern = Mayo MC | 无 | 未复现（MAAS 标注 experimental） |
| SphereLattice / Lattice X/Y Shift | `offset` 参数 | 复现 |
| SphereLattice / Full Spheres Only | `clip` / `is_inside` 判定 | 复现（点必须在 ROI 内） |
| SphereLattice / Create void structures | `generate_rings_and_body`（body = GTV − spheres） | 等价实现 |
| **SCART**（STV 中央消融体积） | 无独立 Python 实现（按 MAAS STV 定义移植：GTV 固定内缩 / 体积百分比缩减） | Rust 端新增实现 |
| RapidRods | 无 | 未复现 |
| Optimization / Evaluation | 部分（CQS/gPVDR/VVF 指标内置于 NACVT） | 部分 |

> **SCART 说明**：SCART（Stereotactic Central Ablative Radiation Therapy）思路是"中央缺氧核心消融 + 外周低剂量壳"。复现 MAAS 用固定 STV 结构实现；而本项目的 `NACVT` 与 SCART 生成算法**脱钩，是独立算法**。

### 1.3 迁移范围

需要移植到 Rust 的算法共 5 族（GUI 下拉框对应关系见 §10）：

1. **Lattice 族**：`SCP`、`AC`、`HCP`、`CVT3D`（复现 MAAS SphereLattice）
2. **SCART（STV）**：GTV 内缩生成中央消融体积（MAAS STV 算法）
3. **SFRTO 优化器**：R/D/offset/rotation 自动搜索（"Auto"）
4. **NACVT**（默认算法，独立于 SCART）
5. **SFRTtomo**（`Tomo-Disk`，TomoTherapy 场景）

不迁移：`Tomo-Ring`、`SFRTPSO`（PSO）。

---

## 2. Rust 端总体架构建议

```
sfrt-core (lib crate, 纯计算, 无 GUI 依赖)
├── geometry/
│   ├── layers.rs        # RoiLayers: BTreeMap<f64, Poly2D>（每 Z 层并集多边形, mm）
│   ├── volume.rs        # 体积（梯形棱柱法）、bounds、GTV 分类
│   ├── erode.rs         # buffer(-margin) 收缩
│   └── sdf.rs           # 3D SDF 网格（体素化 + 距离变换，1mm 分辨率）
├── lattice/
│   ├── scp_ac.rs        # SCP / AC 网格
│   ├── hcp.rs           # 六方最密堆积网格
│   └── cvt.rs           # CVT（Lloyd 迭代 + 间距后处理）
├── scart/
│   └── stv.rs           # SCART: GTV 内缩 STV（固定 margin / 体积百分比）
├── optimize/
│   └── sfrto.rs         # R/D 网格 + 蒙特卡洛位姿搜索
├── nacvt/
│   ├── classify.rs      # Small/Medium/Large 分类 + 物理参数推导
│   ├── generate.rs      # 主循环（能量函数 + Lloyd + 增删球）
│   ├── post.rs          # L1 后处理（SDF 校验/overlap/成对去重/补偿生长）
│   ├── fringe.rs        # L2 边缘球
│   └── metrics.rs       # SRI/NGS/BCI/ISO/gPVDR/VVF/CQS
├── tomo/
│   └── slab.rs          # Tomo-Disk（Tomo-Ring 不迁移）
├── contour/
│   ├── rasterize.rs     # 球 → 每层轮廓（marching squares + 简化）
│   └── rings.rs         # rings & body 生成
└── output/
    ├── rtstruct.rs      # 写回 DICOM-RT（CLOSED_PLANAR）
    └── json.rs          # 中间格式（测试/调试用）
```

GUI 层（GPUI app crate）只做：参数表单（算法下拉、R、D、cushion、ratio、smooth、clip）、后台任务线程（`Task`/`spawn` 跑算法，进度回报 Entity）、结果 ROI 挂树 + 2D/3D 渲染 + 导出。**所有算法逻辑保持在 `sfrt-core` 中纯函数化，便于单测。**

### 2.1 核心数据类型（建议）

```rust
/// 每 Z 层（mm, 患者坐标系）的并集多边形（可含孔洞）
pub type RoiLayers = std::collections::BTreeMap<f64, spade::Geometry<f64>>;

#[derive(Clone, Debug, Serialize)]
pub struct Sphere { pub x: f64, pub y: f64, pub z: f64, pub r_mm: f64 }

#[derive(Clone, Debug, Serialize)]
pub struct Contour { pub z: f64, pub points: Vec<[f64; 2]> }  // ≥4 点(含闭合点), mm

pub struct SfRtResult {
    pub spheres: Vec<Sphere>,
    pub contours: Vec<Contour>,          // 每个峰区 ROI 的每层轮廓
    pub body_contours: Vec<Contour>,     // 可选: body (GTV − spheres)
    pub ring_contours: Vec<RingSet>,     // 可选: 同心环
    pub stats: SfRtStats,                // N, ratio, mean_r, mean_d, min_d, cqs…
}
```

**与已有 Rust viewer 数据的对接**：
- RS 解析已得到"每 ROI、每 CT 层的闭合点序列"→ 按 `round(z, 2)` 分组、同层 `unary_union` 即得 `RoiLayers`（对应 Python `dicomP.get_roi_contours` 的逻辑，Rust 侧已有等价物则直接用）。
- CT 解析已得到各层 `ImagePositionPatient[2]` → 作为栅格化时的 `output_z_positions`（§8.2）。
- 全部算法**直接工作在患者坐标系（LPS），不做 I2C 变换**，与 Python 端一致。

### 2.2 单位约定（重要）

- **算法内部一律 mm**（Python 端 `optimize_parameters_memory` 已统一为 mm）。
- GUI 参数 R 的历史显示单位是 cm（Python GUI 的 `spin_R` 为 cm，NACVT 内部换算 `r_cm = R/10`）；**Rust 端建议表单直接用 mm，内部不再做 cm 换算**，避免歧义。
- 体积单位 cc（cm³）= mm³ / 1000。

---

## 3. 几何基础设施（`geometry`）

所有算法共享的底层操作，需先移植：

1. **`RoiLayers` 构建**：`z → union(Polygon)`；`is_valid` 检查失败时 `buffer(0)` 修复（Python `poly.buffer(0)`）；同层多轮廓 `unary_union`（处理岛屿/孔洞）。
2. **bounds**：`get_roi_bounds` → `(min_x, max_x, min_y, max_y, min_z, max_z)`。
3. **体积**：梯形棱柱法 `Σ (A_i + A_{i+1})/2 · Δz`（`SFRTO.calculate_roi_volume_and_stats`），同时返回三向尺寸；NACVT 另有 `_calculate_gtv_volume`（对 JSON 输入）与 `_estimate_volume_from_layers`（纯层面积）。
4. **侵蚀**：`buffer(-margin, resolution=8/16)`（margin 默认 5mm；`resolution` 是圆弧采样角分辨率参数）。Rust 侧用 `spade` 的 `buffer`（需带圆弧角采样参数，默认 4 象限点会太粗，须显式给 `max_segment_length`/角采样）。
5. **`is_inside(x, y, z)`**：对 z 二分找**最近的轮廓层**（searchsorted 双向比较），再 `poly.contains(Point)`。注意：Python 端对 `abs(z - closest) > 0.3` 的检查已被注释掉，**无 z 容差**（即任何 z 都判到最近层），移植时保持一致。
6. **SDF 网格（NACVT 用）**：见 §6.3。

**Python → Rust 依赖映射总表**：

| Python | Rust 建议 | 说明 |
|---|---|---|
| `shapely`（Polygon/Point/buffer/contains/intersection/simplify） | `spade` + `spade-raster` | 功能对齐良好；`simplify` 用 Douglas-Peucker |
| `scipy.ndimage.distance_transform_edt`（3D） | 自实现 3D EDT（两遍 chamfer 或精确 3D EDT） | 1mm 体素网格，精度要求 ±1 体素 |
| `scipy.spatial.cKDTree.query` | `kd-tree` crate 或自实现（rayon 并行 query） | NACVT 每迭代多次 query |
| `scipy.cluster.vq.kmeans2`（minit='points', iter=20） | 自实现 Lloyd（KDTree 分配 + 均值更新） | 20 次迭代、以初始点为初值 |
| `scipy.spatial.distance.cdist` | 直接 O(N²) 循环 / `ndarray` 广播 | N ≤ ~100，O(N²) 足够 |
| `scipy.ndimage.map_coordinates`（三线性插值 SDF） | 自实现三线性插值（12 行代码） | `_sdf_at` |
| `skimage.measure.find_contours`（marching squares） | `image` crate / `marching-squares` crate / 自实现 | 0.5 阈值 |
| `skimage.draw.polygon` | `spade-raster` 或自实现 scanline 填充 | 多边形栅格化 |
| `numpy` / 随机数 | `ndarray` + `rand`（`StdRng::seed_from_u64(42)` 对应 `np.random.seed(42)`） | 确定性由 seed 保证 |

---

## 4. 算法 1：Lattice 生成（复现 MAAS SphereLattice）

`SFRTG.generate_points_in_volume(shapely_layers, bounds, spacing, algo, offset, rotation)`

**输入约定**：`shapely_layers` 是**已侵蚀**的层（margin 由调用方负责，默认 5mm，见 §4.5）；`spacing`/`offset` 单位 mm；`rotation` 为欧拉角（度），绕 bbox 中心，按 X→Y→Z 顺序合成（§4.4 的 `rotate_point`）。

### 4.1 SCP（Simple Cubic）

```
pad = bbox 对角线长 / 2          # 范围外扩，保证旋转后仍覆盖
xs = arange(min_x-pad, max_x+pad, D)
ys = arange(min_y-pad, max_y+pad, D)
zs = arange(min_z-pad, max_z+pad, D)
对每个 (x, y, z)：
    p = p + offset
    if rotation ≠ 0: p = rotate_point(p)
    if p 在原始 bounds 内 且 is_inside(p): 接受
```

### 4.2 AC（Alternating Cubic）

与 SCP 相同，额外：层序号 `k` 为奇数时，该层 `shift_x = shift_y = D/2`（交错排列）。

### 4.3 HCP（Hexagonal Closest Packed）

```
dx = D
dy = D · √3/2
dz = D · √(2/3)
层 k（z 方向）：
  行 j（y 方向）：
    x_off = 0
    if k 为奇数: x_off += 0.5·D
    if j 为奇数: x_off += 0.5·D
    x 方向按 dx 步进
同样：+offset → 旋转 → bounds 预检 → is_inside
```

### 4.4 旋转（`rotate_point`）

绕中心 `(cx, cy, cz)` 的固定轴欧拉旋转，顺序 X→Y→Z：

```
RotX: y' = y·cos(ax) − z·sin(ax);  z' = y·sin(ax) + z·cos(ax)
RotY: x' = x·cos(ay) + z·sin(ay);  z' = −x·sin(ay) + z·cos(ay)
RotZ: x' = x·cos(az) − y·sin(az);  y' = x·sin(az) + y·cos(az)
```

### 4.5 CVT（CVT3D，对应 MAAS 的 CVT3D 选项）

Lloyd 迭代实现 3D 质心 Voronoi 剖分（均匀分布）：

1. **种子数**：`n_seeds = min( max(1, round(0.5·V_bbox / D³)) , 200 )`（`V_est` 为 bbox 体积的 0.5 估计）。
2. **拒绝采样**：在 bbox 内随机投点，`is_inside` 为真者保留，凑满 `n_seeds`（上限尝试 `100×`）。
3. **密度云**：同法采样 `100 × n_seeds` 个有效点。
4. **K-Means**：`scipy.cluster.vq.kmeans2(density, k=n_seeds, iter=20, minit='points')`——以种子为初值的 Lloyd 迭代 20 轮。Rust 侧：KDTree 分配 + 质心均值更新，20 轮。
5. **间距后处理（贪心去重）**：
   - 最小间距阈值 `(0.9·D)²`（0.9 因子防球重叠）；
   - 先 `np.random.shuffle(centroids)`（随机化剔除顺序，**需 seed**）；
   - 顺序保留：必须在 ROI 内（质心可能漂出凹形边界）且与已保留点距离 ≥ 0.9D。

> 与 MAAS CVT3D（基于 `Voronoi3d` + `CVTGenerator` 的 C# 实现）算法目标相同（质心 Voronoi），但 MAAS 直接做 3D Voronoi 图；本实现用"密度云 K-Means"近似 Voronoi 质心。**迁移时按本实现（密度云 K-Means）移植即可**，无需 3D Voronoi 库。

### 4.6 SFRTO 优化器（"Auto"）

`SFRTO.optimize_parameters_memory(shapely_layers_mm)`：

1. 几何分析：体积、三向尺寸；`is_narrow = min_dim < 20mm`。
2. 侵蚀 5mm（`buffer(-5, resolution=8)`）；空则失败。
3. **双层网格搜索**：
   - R ∈ `[5, 15]` mm 步长 1mm；
   - 对每个 R：D 从 `max(20, 2R+1)` 到 40mm，步长 2mm（`D > 2R` 约束）；
   - 每个 (R, D)：调 `optimize_lattice_pose`。
4. **位姿搜索（蒙特卡洛）**：基准 HCP 无位姿跑一次得 `best_n`；再 50 次随机 `offset ~ U(−D/2, D/2)³`、`rotation ~ U(−45°, 45°)³`，取球数最大者。
5. **约束与评分**：`ratio = N·(4/3)πR³/V ≤ 5%`（窄或 V<50cc 时 ≤8%）；评分 = 球数 N（N 相同时取大 R）。
6. 返回 `(r_mm, d_mm, offset_mm, rotation_deg)`；最终用 HCP + 最优位姿生成。

**性能提示**：最坏 11×11 个 (R,D) × 51 次 HCP 全网格遍历，是 CPU 热点；Rust 侧对 HCP 网格遍历用 `rayon` 并行 + 预筛，预计比 Python 快 20–100×。

### 4.7 GUI 预设参数（Python 端行为，供 UI 对齐）

| 算法 | R 预设 | D 预设 | 备注 |
|---|---|---|---|
| CVT3D / HCP / SCP / AC | 无预设（沿用当前值，默认 7.5mm） | 30mm | 旧版 `get_auto_params` 按体积分档（0.5–0.8cm / 1.2–1.8cm，cm 单位，CLI 遗留）；当前 GUI 未对 lattice 做预设刷新 |
| NACVT | 6.0mm（小肿瘤<50cc 为 7.5mm） | 35mm（大肿瘤>500cc 为 45mm；<50cc 为 4mm） | 按目标 ROI 体积分档；实际由 NACVT 内部自适应，预设仅作初始参考 |
| Tomo-Disk | 15mm | 30mm（Z 向间距 3cm） | R 自动适配 5–15mm |
| SCART (STV) | — | — | 仅 margin / 百分比参数 |

---

## 5. 算法 2：SCART（STV）

对应 MAAS-SFRThelper 的 SCART tab：在选定 GTV 内生成中央高剂量消融体积（**STV**, SCART Treatment Volume），用于对肿瘤缺氧核心处方更高剂量，外周由 GTV 剩余部分承担较低剂量。

### 5.1 算法定义

STV 是 GTV 的向内收缩体，两种参数模式（MAAS 选项对应）：

1. **固定 margin 模式**（fixed margin）：
   ```
   对每个 z 层：stv_layer = gtv_layer.buffer(−margin)
   移除空层
   ```
   margin 单位 mm（建议范围 5–20mm，视 GTV 尺寸）。
2. **体积百分比模式**（percentage reduction）：给定目标体积分数 `f`（如 STV = 50% GTV）：
   - 对 margin 做**二分搜索**：`f(margin)` = 收缩后体积（梯形棱柱法，§3）单调递减；
   - 收敛条件 `|f(m) − target| < 0.5%` 或 margin 区间 < 0.1mm；
   - 上界取 GTV 最深处 SDF（`max_sdf`，保证搜索上界能缩到 0 体积）。

### 5.2 输出

- `stv_contours: Vec<Contour>`：STV 每层轮廓（直接取收缩多边形的顶点坐标，z = 原层 z；无需 §8 栅格化，多边形坐标已足够；可 `simplify(0.15mm)` 降点数）；
- 可选 `shell_contours`：低剂量壳 = 每层 `gtv_layer − stv_layer`（多边形布尔差，可产生带孔多边形，孔轮廓一并输出）。

### 5.3 移植要点

- 完全复用 `geometry` 基础设施：`buffer`、体积、布尔差；**无随机、无迭代优化**，确定性算法，单测最易：
  - 固定 margin 模式：STV 边界到 GTV 边界距离恒等于 margin（采样点验证）；
  - 百分比模式：`V_stv / V_gtv` 命中 target ±0.5%。
- 边界情形：GTV 最窄处 < 2·margin → STV 为空，返回空并给出警告（对应 UI 提示）。

---

## 6. 算法 3：NACVT（v3.0/v3.2）

`NACVT.NACVT(shapely_layers, json_file, structure_name, resolution=1.0, target_ratio=None, smooth_gtv=False, overlap_threshold=0.95, seed=42, sigma_p=5.0, penumbra_cushion=3.0)`
`.generate(n_init, r_base, d_base, iterations=100, alpha=0.8, beta=1.5, gamma=0.5)`

这是 CVT 的**物理化扩展**（从 C# `NACVTGenerator v3.0` 移植而来），把 CVT 的"均匀分布"目标扩展为"体积比约束 + 峰谷比（gPVDR）约束 + 边界/半影硬约束"，并引入 L1 核心 / L2 边缘的分层球策略（独立算法，与 SCART 脱钩）。

### 6.1 初始化与分类（`_classify_gtv`）

1. GTV 体积（JSON 优先，否则层面积梯形法）。
2. 按体积分类并设定目标体积比 η 与几何参数：

| 类别 | V (cc) | η (low/mid/upper) | overlap 阈值 | R 范围 (mm) | HCND 范围 |
|---|---|---|---|---|---|
| Small | <200 | 0.010 / 0.015 / 0.12 | 0.90 | 5.0–10 | 2.0–2.5 |
| Medium | 200–500 | 0.020 / 0.035 / 0.08 | 0.95 | 5.0–10 | 1.5–2.0 |
| Large | >500 | 0.030 / 0.035 / 0.05 | 0.95 | 5.0–10 | 1.0–1.8 |

> R 范围已统一收窄为 5–10mm（临床观察到旧分档 3.5–12mm 变异性过大）；`L2_R_MIN` 同步为 5.0mm，L2 fringe 球半径恒为 5.0mm。极小 ROI（max_sdf < r_min）仍按 `max(1.0, 0.90·max_sdf)` 让步。

3. **物理推导 R_opt**（CVT 间距理论，`compute_optimal_radius`）：
   ```
   η_l1 = 0.85 · η            # L1 核心占体积预算的 85%
   C = (4π / (3·η_l1))^{1/3}  # 单位球体积/目标体积比特征长度
   R_opt = 4σ_p / (K_CVT·C − 2),  K_CVT = 0.87, σ_p = 5mm (半影宽度)
   r_base = clip(R_opt, r_min, r_max)
   d_base = 2·r_base + 2·σ_p   # 半影感知最小间距
   n_max = max( max(8|5, ⌊V/50⌋), ⌈2·N_expected⌉ ),  N_expected = η_l1·V / V_sphere(R_opt)
   boundary_margin = r_base + penumbra_cushion   # 球心到边界距离（球缘留 cushion）
   l2_r_max = r_min   # L2 小球上限 = L1 下限（无缝过渡）
   ```
4. `target_ratio`（GUI 传入）覆盖 η：`η_mid = target`，low/high = ±0.01，并重推 R/D/n_max。
5. Medium 类（或 `smooth_gtv`）做形态学闭运算：`buffer(+2).buffer(−2)`。

### 6.2 自适应调整（`_precompute_geometry` 尾部）

基于 SDF 网格最大值 `max_sdf`（GTV 最深处到边界的距离）：
- `r_base > 0.40·max_sdf` → 下调至 `max(r_min, 0.40·max_sdf)`（保证深处能放多球）；
- `max_sdf < 2·boundary_margin`（窄长 GTV）→ `margin = min(margin, 0.55·max_sdf)`，且 `max_sdf < 2·r_base` 时 `r_base = max(r_min, min(r_base, 0.6·max_sdf))`；
- `max_sdf < r_min` → `r_min = max(1.0, 0.90·max_sdf)`（几何过薄时让步）。

### 5.3 SDF 网格预计算

1. bbox 外扩 pad=5mm，按 `resolution=1mm` 体素化 3D mask。
2. **z 匹配容差**：对每个体素层 z，找最近轮廓层；`z_tolerance = max(0.51·最大层间距, 1.5·resolution)`，超差则该层不填充（保证轮廓间断层连续填充）。
3. 用 `skimage.draw.polygon` 填充每层多边形（含孔洞）。
4. `sdf = distance_transform_edt(mask) · resolution`（mm）；`valid_voxels = sdf>0 的体素世界坐标`；`voxel_weights = sdf[valid]`（到边界距离，mm）。
5. `_sdf_at(pos)`：三线性插值（`map_coordinates order=1`，越界取 0 = 边界）。**Rust 侧自实现三线性插值即可，无需重实现 EDT 的插值。**

### 6.4 主循环（`generate`）

1. **活动体素**：`sdf ≥ boundary_margin` 的体素；不足 100 个则放宽到 `max(r_base, 0.5·margin)`；仍不足 50 个则用全部有效体素。
2. **种子**：`n = clip(max(n_min=3, max(N_expected, ⌊V/50⌋)), 3, n_max)`（`n_init` 可覆盖）；按 `p ∝ √(sdf)` 无放回抽样 n 个体素作初始质心，半径全为 `r_base`。
3. **能量函数**（每迭代计算）：
   ```
   ratio = Σ(4/3)πr³ / V_GTV
   gPVDR = mean_{i<j} d_ij / (r_i + r_j + 2σ_p)      # 几何峰谷比代理
   gap   = max(0, d_max − d_gap_tol) / 10,  d_gap_tol = 0.5·d_char, d_char = (6V/π)^{1/3}·10
   E = α·|ratio − η_l1| + β·(1/gPVDR) + γ·(gap),  α=0.8 β=1.5 γ=0.5
   收敛: it>20 且 |E − E_prev| < 0.003
   ```
4. **每 5 轮（it>0）**：
   - 半径整体缩放 `scale = 1 + 0.1·(η_l1 − ratio)`，clip 到 [r_min, r_max]；
   - **加球**（ratio < 0.9·η_l1 或 d_max > gap_tol，且 N < n_max）：在全部有效体素中找**离质心集合最远**的体素，`new_r = min(r_base, max(r_min, sdf−cushion))`，硬约束 `sdf ≥ new_r + 0.5·cushion` 才加入；
   - **删球**（ratio > 1.1·target_upper 且 N > n_min）：删最后一个。
5. **Lloyd 重定心**：KDTree 把活动体素分给最近质心，质心 → 其体素均值（空单元随机重投）。
6. **SDF 投影**：质心 `sdf < r + cushion` 时沿指向 GTV 质心方向推入 `1.2·(min_required − sdf)`；若仍不够则缩半径到 `max(r_min, new_sdf·0.90)`。
7. 迭代上限 `iterations`（GUI 传 50，签名默认 100）。

### 6.5 L1 后处理（四道闸门）

1. **硬 SDF 校验**：`sdf < r` → 缩到 `0.92·sdf`（≥r_min 则保留）；否则向内平移 `1.5·(r−sdf)` 再验；仍失败则剔除。最小体积门：`V_sphere ≥ 0.9·V_sphere(r_min)`。
2. **精确 Shapely overlap**：`_calculate_overlap`——对球与轮廓相交的每一层，按 `r_slice = √(r² − Δz²)` 生成圆，计算 `圆∩多边形 / 圆` 的面积占比平均；`< overlap_threshold`（0.90/0.95）**硬剔除**（不缩球）。
3. **成对 d_min 去重**：`d_min(i,j) = min(r_i + r_j + σ_p, 0.9·(V/N)^{1/3})`；循环找最近点对，违距则删 sdf 较小者，最多删 `max(2, N/4)` 个。
4. **补偿生长/裁剪**：`ratio < η_l1 − 0.01` → 最多 10 轮：对 `sdf − r − cushion > 0.5mm` 的球生长 `min(0.4·余量, 1.5mm)`；无余量则尝试在远点加新球。`ratio > 1.1·target_upper` → 最多 10 轮 `r *= 0.95`。

### 6.6 L2 边缘球（Fringe）

1. 预算：`L2_VTV = max(0, η_mid·V − L1_VTV, 0.005·V)`。
2. 候选体素：`sdf ≥ l2_r_min(5.0mm)`（无上限 cap）。
3. 贪心 ≤50 次（连续 15 次失败终止）：在候选中（步长抽稀至 ≤800 个）找**到所有已存球表面距离**（`d − r`）最大的体素；
   - `l2_r = clip(0.85·sdf, l2_r_min, l2_r_max(=r_min))`；
   - 对 L1：表面间隙须 ≥ `l2_r + 1mm`；对 L2：表面间隙 ≥ 1mm；`sdf ≥ l2_r`（**只做 SDF 校验，不做 Shapely overlap**）。
4. 成功后加入并累加 VTV，重置失败计数。

### 6.7 输出与质量指标

输出 `[(x,y,z), r_cm]`（半径以 cm 返回，Rust 侧建议统一 mm）。日志文件含全部球坐标与统计。

**CQS（Composite Quality Score）**，六项均归一到 [0,1]：

| 指标 | 定义 | 权重 |
|---|---|---|
| SRI | `1 − std(min_dists)/mean(min_dists)`，min_dists 为每点到最近邻距离（均匀性） | 0.10 |
| NGS | `1 − d95/d_char`，d95 = 有效体素到最近质心的 95 百分位距离（覆盖） | 0.20 |
| BCI | `1 − Σ|sdf − r|/sdf / N`（球缘贴边度/边界一致性） | 0.20 |
| ISO | `1 − (max_var − min_var)/max_var`（三向方差各向同性） | 0.10 |
| gPVDR | `min(1, gPVDR/1.5)`（峰谷比代理） | 0.25 |
| VVF | `min(1, (1 − 覆盖体素比例)/0.8)`，覆盖 = `d ≤ r_i + σ_p`（谷区体积占比） | 0.15 |

`CQS = SRI^0.1 · NGS^0.2 · BCI^0.2 · ISO^0.1 · gPVDRn^0.25 · VVFn^0.15`（任一核心指标为 0 → CQS=0）。

**性能提示**：NACVT 是最重的模块（1mm SDF 网格 + 每轮 KDTree 全量 query + O(N²) gPVDR/cdist + Shapely 逐层交集）。Rust 侧：SDF 预计算一次；KDTree 用 rayon 批量 query；gPVDR 与 overlap 检查可并行。预期 500–1000cc GTV 在 1–5 秒内完成（Python 端为 5–30s）。

---

## 7. 算法 4：SFRTtomo（Tomo-Disk；Tomo-Ring 不迁移）

`SFRTtomo.generate_slabs(shapely_layers, algo, R, D=30.0, thickness=10.0, margin=5.0, target_ratio)`

面向 TomoTherapy 的 **1D-Slab / 层饼式 SFRT**：只在 Z 轴方向制造峰谷（Jaw 截断友好，MLC 少开关，降低 MF/出束时间）。峰区为横断层大圆盘（或圆环）。

常量：`R_MIN=5mm`、`R_MAX=15mm`、`margin=5mm`（低剂量外壳）、`INNER_RATIO=0.5`（环内径=外径×0.5）。

### 7.1 Slab 中心

`z_center = (z_min+z_max)/2`，中心列 `z_center ± k·D`（k 覆盖两端各外扩 1 层）。

### 7.2 PASS 1（逐 CT 层收集候选）

对每个有轮廓的 z：
1. 该 z 落在某个 slab 半厚（±5mm）内才处理；
2. 侵蚀：`buffer(−5)`，失败降级 `buffer(−2.5)`，再失败用原多边形；`GeometryCollection` 取其中 Polygon 并并集；
3. **最佳圆心**：`centroid`（若在内部）与 `representative_point()` 两个候选，取**最大内切圆半径**（= 圆心到边界距离）更大者；
4. `max_r < 5mm` → 跳过；
5. `r_used = clamp(min(R 或 max_r), 5, 15)`（R 给定则取 `min(R, max_r, R_MAX)`，否则 `min(max_r, R_MAX)`）。

### 7.3 体积比约束（target_ratio，GUI 默认 ~5%）

`total_disk_area = Σ π·r_used²`，若超过 `total_gtv_area · target_ratio`，统一缩放 `k = √(budget/area)`（面积按 k² 缩），`r_used = clamp(r·k, 5, max_r)`。

### 7.4 PASS 2（构建形状）

1. 圆盘：`center.buffer(r_used, resolution=64)`（64 段圆弧高分辨率圆）；
2. **Ring 模式（不迁移，仅作背景）**：`inner_r = max(5, 0.5·r_used)`，`disk.difference(inner_circle)`；
3. **包含判定**：若 `eroded_poly.contains(disk)` 则整圆保留（`is_regular=true`），否则 `disk ∩ eroded_poly`（边缘被裁剪，`is_regular=false`）；
4. 输出每层轮廓点（外环 + Ring 的内环孔洞），z 重打为该层 z；附 `slice_info`（r_used、center、max_r、is_regular）。

**输出是"每 Z 层的 2D 轮廓"而非球**，因此 §8 的栅格化管线对它不适用，直接由多边形坐标生成 DICOM 轮廓即可（点数已足够，可再做 `simplify(0.15)`）。

---

## 8. 球 → 轮廓（栅格化管线，`SFRTG.rasterize_and_contour`）

Lattice/CVT/NACVT/PSO 的球集合作为 RTSTRUCT 轮廓输出前的最后一步。

### 8.1 单层栅格化（`_rasterize_single_z`）

1. 收集 `|z − z_sphere| < r` 的球；
2. 2D 网格：`res = 0.5mm`，范围 = ROI bounds ± `pad(= max_r + 0.5)`；
3. 每球按 `r_slice = √(r² − Δz²)` 画圆（距离平方比较，无开方逐点判断）；
4. **clip**（可选）：取最近原始轮廓层（>5mm 则不 clip），`skimage.draw.polygon` 画 ROI mask（孔洞置 False），`mask &= roi_mask`；
5. `skimage.measure.find_contours(mask, 0.5)`（marching squares）提取轮廓；
6. 世界坐标还原 → `LineString.simplify(0.15mm, preserve_topology)` 去阶梯伪迹；
7. **DICOM 约束：闭合轮廓 ≥4 点**（3 顶点 + 闭合点），不足则用原始点。

### 8.2 统一 Z 栅格映射（v3.2，GUI 实际使用路径）

1. 在 `[min_z − max_r − 1, max_z + max_r + 1]` 上建 **1mm 均匀 z 栅格**，逐层执行 7.1；
2. 对每个**输出 z**（= 实际 CT 层 `ImagePositionPatient[2]`）：找 ±(半层间距 + 0.5) 内最近的均匀 z，把其轮廓点 **z 重打**为该 CT 层 z；
3. 保证每个 CT 层至多取一份轮廓，避免重复/缺层。

**Rust 侧**：per-slice 栅格化天然可并行（rayon over z）；marching squares 用 `image` 生态或 16-case 自实现；`output_z_positions` 直接来自 viewer 已有的 CT 层位列表。

### 8.3 Rings & Body（`main_gui.generate_rings_and_body`，可选）

以球集合（NACVT 结果）的每层并集多边形为基底：
- `rings_config = [(d1, name1), (d2, name2), …]`：对每层依次 `buffer(d)` 与上一级 `buffer` 做差集，得到同心环 ROI（`prev_buffer` 迭代）；
- body：`GTV − 球集合`（每层 `body_polys = gtv_poly − nacvt_union`）；
- 输出命名如 `1GTV_Nacvt`、`1body-spheres2`，z 取 `all_z = 球层 ∪ GTV 层`。

---


## 9. 移植顺序与测试策略

### 9.1 阶段划分（每阶段独立可验证）

| 阶段 | 内容 | 验证方式 |
|---|---|---|
| P0 | `geometry`：layers/bounds/volume/erode/is_inside/SDF | 对 Python 输出做逐值比对（体积 ±0.5%、bounds 精确、SDF 最大差 ≤1mm） |
| P1 | Lattice（SCP/AC/HCP）+ CVT + SFRTO | 固定 seed，球点集 JSON 比对：点数一致 + 每点距离 < 0.5mm（排序后贪心匹配） |
| P2 | SCART（STV） | 固定 margin：边界距离恒等于 margin；百分比：V_stv/V_gtv 命中 ±0.5%；shell 孔洞拓扑校验 |
| P3 | NACVT | 同 P1；额外比对 stats（N、ratio ±0.3%、mean_r ±0.2mm、CQS ±0.02 参考值） |
| P4 | SFRTtomo（Tomo-Disk） | 每层轮廓 Hausdorff 距离 < 0.5mm |
| P5 | 栅格化 + rings/body | 轮廓点数/形状比对（`simplify` 后 0.15mm 容差） |
| P6 | RTSTRUCT 导出 + GUI 集成 | 导出文件回读（本 viewer 自己的 RS 解析器）做往返测试 |

### 9.2 Golden-test 方法

1. Python 端对 `testdata` 患者批量运行（`batch_nacvt.py` / `batch_tomo.py` 已有），把**球坐标 + 统计量**导出 JSON 作为期望值；
2. Rust 单测读取同一输入（RS 文件 → `RoiLayers`），比对输出；
3. **确定性**：所有随机源固定 `seed=42`（Python `np.random.seed(42)`/`random.seed(42)`）；Rust 用 `StdRng::seed_from_u64(42)`。注意：Python 的 `random` 与 `np.random` 是两条独立流，Rust 侧用两个独立 Rng 实例分别模拟（种子分别 42 与 42，流顺序与 Python 调用顺序对齐）；**Lattice 类算法无随机（除 CVT），NACVT/CVT 的比对若因随机流顺序差异导致个别球不同，允许"集合级"容差（见 §9.1）**。
4. 建议先做**确定性子集**（SCP/HCP/AC/SCART/tomo 完全确定）打通管线，再做 CVT/NACVT（带随机容差）。

### 9.3 已知数值敏感点

- `buffer(resolution=…)` 的圆弧采样：shapely 的 `resolution` 参数控制象限角分段数，spade 需换算为 `max_segment_length`（`2πr/4/resolution` 量级），采样差异会侵蚀层边缘造成 1–2mm 级球数差——**测试容差据此放宽**；
- `distance_transform_edt` 是精确 EDT，chamfer 近似在凹角处有 1 体素偏差（可接受）；
- 浮点：全程 f64；z key 用 `round(z, 2)` 作整数化键（×100 后 i32）避免浮点 map key。

---

## 10. GUI 集成（GPUI 端）

### 10.1 算法面板（Rust GUI，按迁移范围重组）

> Python GUI 原始下拉为 `NACVT / CVT / HCP / Auto / PSO / Tomo-Disk / Tomo-Ring`（`ACVT` 有代码分支但未入下拉）。Rust GUI 按 §1.3 迁移范围重组为下表，算法与章节一一对应。

#### 算法下拉（7 + 1 项）

| 下拉项 | 对应算法 | 功能说明 | 结果形态 |
|---|---|---|---|
| `NACVT`（默认） | §6 | 体积比约束的自适应球集合（L1 核心 + L2 边缘），R/D 内部自适应 | 变半径球 → 轮廓 |
| `CVT3D` | §4.5 | 质心 Voronoi 均匀分布（Lloyd 迭代），密度由 D 决定 | 定半径球 → 轮廓 |
| `HCP` | §4.3 | 六方最密堆积网格（最密规则排布） | 定半径球 → 轮廓 |
| `SCP` | §4.1 | 简单立方网格（正交排布，最稀疏规则格） | 定半径球 → 轮廓 |
| `AC` | §4.2 | 交替立方（奇偶层 D/2 交错，密度介于 SCP 与 HCP 间） | 定半径球 → 轮廓 |
| `SCART (STV)` | §5 | GTV 内缩生成中央消融体积（固定 margin / 体积百分比） | 每层轮廓（无球） |
| `SFRTtomo`（Tomo-Disk） | §7 | TomoTherapy 1D-Slab：横断层大圆盘，仅 Z 向峰谷 | 每层圆盘轮廓（无球） |
| `Auto`（SFRTO，辅助项） | §4.6 | 自动搜索 R/D/offset/rotation，收敛后以 HCP 生成；成功后回写 R/D 并把下拉切到 `HCP`，失败则用当前 R/D 继续 | 同 HCP |

#### 选项 × 算法关联矩阵

`✓` 强相关（改变结果形态/数量）；`○` 弱相关（仅参考/边界）；`—` 无影响（该算法忽略此选项）

| 选项 | SCP / AC / HCP | CVT3D | NACVT | SCART | SFRTtomo | Auto |
|---|---|---|---|---|---|---|
| Sphere R | ○ 仅栅格化球径 | ○ 仅栅格化球径 | ○ 初始 r_base（内部重推） | — | ✓ 外径（钳制 5–15mm） | —（自动搜索） |
| Spacing D | ✓ 网格步长 | ✓ 种子数 + 0.9D 去重 | ○ d_base（内部重推覆盖） | — | ✓ Z 向 slab 间距 | —（自动搜索） |
| Target Ratio | — | — | ✓ 覆盖 η 并重推参数 | —（用自身 %/margin） | ✓ 面积预算（Auto→5%） | — |
| Smooth GTV | — | — | ✓ 形态学闭运算 | — | — | — |
| Overlap Thresh | — | — | ✓ 逐层面积硬门限 | — | — | — |
| Cushion | — | — | ✓ 球缘到边界最小距离 | — | — | — |
| Rings & Body | ✓ 后处理 | ✓ 后处理 | ✓ 后处理 | ○（用自身 shell 选项） | — | ✓（HCP 后处理） |

#### 各选项详细说明

1. **Target ROI**（下拉）：来自 RS 解析的 ROI 列表（建议默认过滤 GTV/PTV 类型）。所有算法的输入源；NACVT/SCART/Auto 要求实心块状区域（体积计算与 SDF 依赖它）；SFRTtomo 要求横截面足够大（最窄处 ≥ 2·margin + 2·R_MIN，否则无 slab）。
2. **Sphere R（mm）**（数值框，范围 0.1–50）：
   - **SCP/AC/HCP/CVT3D**：R **不影响球心数量与位置**（球心只由 D 与 ROI 几何决定），仅决定栅格化阶段的球体尺寸——用户看到的"峰区球径"。注意 lattice 族**不约束球间重叠**，R 过大（接近 D/2）时相邻球重叠，体积比统计会超实际；建议 R ≤ 0.4·D。
   - **NACVT**：R 以 `r_base = R/10 (cm→mm 基准)` 传入，但 NACVT 内部按物理公式重推 R_opt 并 clip 到类别范围，R 仅作**初始参考**；切换算法时按目标 ROI 体积预设刷新（V>500cc：R=6/D=45；V<50cc：R=7.5/D=4；否则 R=6/D=35）。
   - **SFRTtomo**：R 是**期望外径**，逐层钳制 `clamp(min(R, max_r, 15), 5, 15)`（max_r = 该层最大内切圆半径）。
   - **SCART**：不使用（由 margin/百分比决定）。
3. **Spacing D（mm）**（数值框，范围 1–100）：
   - **SCP/AC/HCP**：网格步长，球心数 ≈ ∝ 1/D³，是 lattice 族的**主参数**；
   - **CVT3D**：决定种子数 `n = 0.5·V_bbox/D³`（上限 200）与去重阈值 0.9D；
   - **NACVT**：传入 `d_base`，但内部 `d_base = 2·r_base + 2σ_p` 重推，仅作弱参考；
   - **SFRTtomo**：Z 向 slab 中心间距（`z_center ± k·D`），是 Tomo 的**主参数**；
   - **SCART / Auto**：不使用（Auto 由搜索得出）。
4. **Target Ratio**（下拉：`Auto / <=1% / 1%-3% / 3%-5% / ~10% / ~20%` → 0.01/0.02/0.04/0.10/0.20）：
   - **NACVT**：覆盖类别默认 η（band ±0.01），并据此重推 R/D/n_max——**NACVT 的核心约束参数**；
   - **SFRTtomo**：`Auto` 时取 5%；总圆盘面积超过 `GTV 面积 × ratio` 时统一缩放半径 `k = √(budget/area)`；
   - **其余算法**：无影响（lattice 的体积比是 R/D 的结果而非约束，Auto 内部用 5–8% 限制作搜索过滤）。
5. **Smooth GTV**（开关，默认关）：仅 **NACVT**；对 GTV 层做形态学闭运算 `buffer(+2mm).buffer(−2mm)` 消除勾画毛刺；Medium 类 GTV 默认自动启用。
6. **Overlap Thresh（%，默认 95）**：仅 **NACVT**；球在相交各层的"圆∩GTV 面积占比"平均值低于该值则整球剔除（硬门限，不缩球）；小肿瘤类默认降至 90%。
7. **Cushion（mm，0–15，默认 3）**：仅 **NACVT**；球缘到 GTV 边界的最小距离（`boundary_margin = r_base + cushion`）。调小 → 球更多更贴边；调大 → 球更少更安全。
8. **Generate Rings & Body**（开关 + 前缀输入，默认 `1GTV_Nacvt`）：仅对**球基结果**（NACVT/CVT3D/HCP/SCP/AC）有效：以球并集多边形生成同心环 ROI + body（GTV − spheres，谷区避让结构，对应 MAAS "Create void structures"）。SFRTtomo 无此需求；SCART 用自己的低剂量壳（shell）选项。
9. **SCART 专属选项**：模式（固定 margin / 体积百分比）、参数值（margin mm 或目标 %）、是否生成 shell——与上表矩阵一致，仅 SCART 使用。
10. **Create**：后台 `Task` 运行算法（NACVT/Auto 为重计算，禁止阻塞 GPUI 主线程），进度/统计写入结果文本框。**Export**：把当前全部 ROI 导出 RTSTRUCT（§10.2）。
11. **自动预设刷新**：切换算法时按上表刷新 R/D 显示值（NACVT 按 ROI 体积分档；SFRTtomo 固定 R=15/D=30）；`Auto` 成功后回写搜索到的最优 R/D。

#### 结果命名规则（对齐 Python GUI）

- 球基：`{ROI}_{algo}_{R:.1f}_{D:.1f}`（NACVT 的 R/D 用实际均值 `R_actual/D_actual`）；
- SFRTtomo：`{ROI}_{Tomo-Disk}_{r_mean:.0f}_{D:.0f}`；
- SCART：`{ROI}_STV_{margin 或 pct}`；
- 重名时追加 `_1, _2, …`。

### 10.2 结果落地

1. 算法输出 `SfRtResult`；
2. 新 ROI 挂到患者树：峰区 ROI（命名规则见 §10.1，如 `GTV_NACVT_6.0_35.0`）、body ROI、ring ROI、STV/shell ROI；
3. 2D 视图：叠加新 ROI 轮廓（当前层）；3D 视图：球体/表面渲染；
4. 统计输出：N、填充体积（cc）、体积比、耗时、mean/min D、CQS（NACVT）；
5. 导出：写回 RTSTRUCT（新 StructureSetROI + ROIContour，CLOSED_PLANAR，ContourData 为 `[x1,y1,z1,x2,y2,z2,…]`，z 取 CT 层位）；或导出 JSON 供外部使用。

### 10.3 与既有 Plan/Dose 能力的联动（扩展项，非本次必须）

- RTDOSE 已解析 → 可计算峰区/谷区 DVH、实测 PVDR（对应 MAAS Evaluation 的 3D 聚类：80 百分位峰 / 20 百分位谷阈值法）；
- RTPLAN 已解析 → 生成后直接引用新 ROI 做优化前检查（峰区/谷区命名规范）。

---

## 附录 A：GUI 参数→算法参数映射（Python 实测）

| GUI 项 | 传参 |
|---|---|
| Algorithm=NACVT | `NACVT(layers, json=None, name, resolution=1.0, target_ratio, smooth_gtv, penumbra_cushion)`；`generate(n_init=None, r_base=R/10 (cm), d_base=D (mm), iterations=50)` |
| Algorithm=SCP/AC/HCP/CVT3D | `layers_eroded = buffer(-5mm)`；`generate_points_in_volume(layers_eroded, bounds, spacing=D (mm), algo, offset, rotation)`；栅格化用 R (mm)（GUI 的 R/D 单位均为 mm） |
| Algorithm=Auto | `SFRTO.optimize_parameters_memory(layers_mm)` → HCP 生成 |
| Algorithm=SCART | `stv(layers, mode, value)`：固定 margin 用 `buffer(−margin)` 逐层收缩；百分比用 margin 二分搜索命中目标体积分数；输出 STV 轮廓（+可选 shell） |
| Algorithm=Tomo-Disk | `SFRTtomo.generate_slabs(layers, 'Tomo-Disk', R, D, thickness=10, margin=5, target_ratio)` |
| Clip 输出 | `rasterize_and_contour(..., clip=True, output_z_positions=CT 层 z 列表, res=0.5)` |

## 附录 B：未迁移 / 后续可选

- MAAS 的 Mayo MC、RapidRods、Eclipse Optimization/Evaluation 模块（本 viewer 可用自有 RTPLAN/RTDOSE 能力另起模块实现）；
- `Tomo-Ring`（环状 slab，本次裁剪，代码已存在于 `SFRTtomo.py`，后续可快速补回）；
- `SFRTPSO`（PSO，变半径粒子群，接口独立，后续可补）；
- `adaptiveCVT`（已被 NACVT 取代，仅历史兼容）；
- Pinnacle `.roi` 文本格式解析（`SFRTG.parse_roi_file`）——Rust viewer 以 DICOM 为主，若需兼容 Pinnacle 导出可后补。
