//! NACVT v3.0（§6）：CVT 的物理化扩展——体积比约束 + 峰谷比（gPVDR）+ 边界/半影硬约束，
//! L1 核心 / L2 边缘分层球策略（独立算法，与 SCART 脱钩）。
//!
//! 流程：体积分类 → R_opt 物理推导 → SDF 网格 → 主循环（能量/缩放/加删球/Lloyd/SDF 投影）
//! → L1 四道闸门（硬 SDF / overlap / d_min 去重 / 补偿生长）→ L2 fringe → CQS 质量评分。
//!
//! 随机源固定 seed（默认 42）；overlap 用 mask 圆盘近似 Shapely 逐层交集。
use crate::geometry::layers::RoiLayers;
use crate::geometry::sdf::SdfGrid;
use crate::Sphere;
use rand::{rngs::StdRng, Rng, SeedableRng};
use rayon::prelude::*;
use std::sync::atomic::AtomicBool;

/// L2 fringe 球半径下限（mm）：与分档 r_min 统一收窄，避免小球变异性过大。
const L2_R_MIN: f64 = 5.0;
const L2_GREEDY_MAX: usize = 50;
const L2_FAIL_LIMIT: usize = 15;
const L2_CAND_CAP: usize = 800;
/// containment 安全裕量（mm）：吸收 chamfer/插值网格误差，保证球面不贴边/不越界。
const CONTAIN_MARGIN: f64 = 0.5;
/// Lloyd 单轮最大位移（mm）：防止质心跳变导致球冲出 ROI 或分布振荡。
const LLOYD_MAX_STEP: f64 = 2.0;

/// NACVT 参数（GUI 预设仅作初始参考；R/D 由 §6.1 物理推导自适应）。
#[derive(Clone, Debug)]
pub struct NacvtParams {
    /// GUI target_ratio 覆盖 η_mid（None → 类别默认）。
    pub target_ratio: Option<f64>,
    /// 主循环迭代上限（GUI 传 50，签名默认 100）。
    pub iterations: usize,
    pub seed: u64,
    /// 半影宽度 σ_p（mm）。
    pub sigma_p: f64,
    /// 半影缓冲（球心到边界距离附加量，mm）。
    pub penumbra_cushion: f64,
    /// overlap 阈值覆盖（None → 类别默认 0.90/0.95）。
    pub overlap_threshold: Option<f64>,
    /// 强制形态学闭运算（Medium 类自动）。
    pub smooth_gtv: bool,
}

impl Default for NacvtParams {
    fn default() -> Self {
        Self {
            target_ratio: None,
            iterations: 100,
            seed: 42,
            sigma_p: 5.0,
            penumbra_cushion: 3.0,
            overlap_threshold: None,
            smooth_gtv: false,
        }
    }
}

/// NACVT 输出：球集合（mm）+ 质量指标。
#[derive(Clone, Debug)]
pub struct NacvtResult {
    pub spheres: Vec<Sphere>,
    /// 复合质量评分 CQS ∈ [0,1]。
    pub cqs: f64,
    /// 总体积比（球体积和 / GTV 体积）。
    pub volume_ratio: f64,
    pub mean_r: f64,
    /// 几何峰谷比代理。
    pub gpvdr: f64,
    /// 最大越界量（mm，原始 GTV 1mm SDF 口径，max(0, r−sdf)）。
    /// 正常路径下恒为 0（containment 不变量）；>0 即回归哨兵，提示闸门失效。
    pub max_protrusion: f64,
}

/// 体积分档配置（§6.1）。
struct ClassCfg {
    eta_low: f64,
    eta_mid: f64,
    eta_upper: f64,
    overlap: f64,
    r_min: f64,
    r_max: f64,
    is_medium: bool,
}

fn classify(v_cc: f64) -> ClassCfg {
    if v_cc < 200.0 {
        ClassCfg {
            eta_low: 0.010,
            eta_mid: 0.015,
            eta_upper: 0.12,
            overlap: 0.90,
            r_min: 5.0,
            r_max: 10.0,
            is_medium: false,
        }
    } else if v_cc <= 500.0 {
        ClassCfg {
            eta_low: 0.020,
            eta_mid: 0.035,
            eta_upper: 0.08,
            overlap: 0.95,
            r_min: 5.0,
            r_max: 10.0,
            is_medium: true,
        }
    } else {
        ClassCfg {
            eta_low: 0.030,
            eta_mid: 0.035,
            eta_upper: 0.05,
            overlap: 0.95,
            r_min: 5.0,
            r_max: 10.0,
            is_medium: false,
        }
    }
}

/// 生成 NACVT 球集合。`layers` 为原始 ROI 层（Medium/smooth 时内部做闭运算）。
pub fn generate(
    layers: &RoiLayers,
    p: &NacvtParams,
    cancel: &AtomicBool,
) -> Result<NacvtResult, rtview_core::CoreError> {
    use rtview_core::CoreError;
    crate::check_cancel(cancel)?;
    if layers.is_empty() {
        return Err(CoreError::InvalidArgument("NACVT 目标 ROI 为空".into()));
    }
    let v = layers.volume();
    if v <= 0.0 {
        return Err(CoreError::InvalidArgument("NACVT 目标 ROI 体积为 0".into()));
    }
    let v_cc = v / 1000.0;
    let cfg = classify(v_cc);

    // η：target_ratio 覆盖 η_mid，low/high = ±0.01（§6.1 步骤 4）。
    let mut eta_mid = cfg.eta_mid;
    let mut eta_low = cfg.eta_low;
    let mut eta_upper = cfg.eta_upper;
    if let Some(t) = p.target_ratio {
        eta_mid = t.clamp(0.001, 0.5);
        eta_low = eta_mid - 0.01;
        eta_upper = eta_mid + 0.01;
    }
    let _ = eta_low; // 能量函数仅用 η_l1/η_upper；low 保留供日志扩展。
    let overlap_threshold = p.overlap_threshold.unwrap_or(cfg.overlap);

    // Medium 类（或 smooth_gtv）：形态学闭运算 buffer(+2).buffer(−2)（§6.1 步骤 5）。
    let closed = if cfg.is_medium || p.smooth_gtv {
        let c = layers.close(2.0);
        if c.is_empty() {
            None
        } else {
            Some(c)
        }
    } else {
        None
    };
    let work: &RoiLayers = closed.as_ref().unwrap_or(layers);

    // SDF 网格（§6.3）。
    let grid = SdfGrid::from_layers(work);
    let max_sdf = grid.max_sdf();
    if max_sdf <= 0.0 {
        return Err(CoreError::InvalidArgument(
            "NACVT：SDF 网格为空（ROI 过薄或层间断层过大）".into(),
        ));
    }

    // R_opt 物理推导（§6.1 步骤 3）。
    let eta_l1 = 0.85 * eta_mid;
    let c = (4.0 * std::f64::consts::PI / (3.0 * eta_l1)).cbrt();
    let k_cvt = 0.87;
    let r_opt = 4.0 * p.sigma_p / (k_cvt * c - 2.0);
    let mut r_min = cfg.r_min;
    let r_max = cfg.r_max;
    let mut r_base = r_opt.clamp(r_min, r_max);
    let v_sphere_base = (4.0 / 3.0) * std::f64::consts::PI * r_base.powi(3);
    let n_expected = eta_l1 * v / v_sphere_base;
    // n_max：max(8, ⌊V_cc/50⌋) 与 ⌈2·N_expected⌉ 取大（§6.1；"8|5" 取 8）。
    let n_max = ((v_cc / 50.0).floor() as usize)
        .max(8)
        .max((2.0 * n_expected).ceil() as usize);
    let mut boundary_margin = r_base + p.penumbra_cushion;

    // 自适应调整（§6.2，按序应用）。
    if r_base > 0.40 * max_sdf {
        r_base = r_min.max(0.40 * max_sdf);
    }
    if max_sdf < 2.0 * boundary_margin {
        boundary_margin = boundary_margin.min(0.55 * max_sdf);
    }
    if max_sdf < 2.0 * r_base {
        r_base = r_min.max(r_base.min(0.6 * max_sdf));
    }
    if max_sdf < r_min {
        r_min = (0.90 * max_sdf).max(1.0);
    }
    let l2_r_max = r_min.max(L2_R_MIN);

    // 有效体素与活动体素（§6.4 步骤 1）。
    let voxels = grid.valid_voxels();
    if voxels.is_empty() {
        return Err(CoreError::InvalidArgument("NACVT：无有效体素".into()));
    }
    let mut active: Vec<([f64; 3], f64)> = voxels
        .iter()
        .filter(|(_, s)| *s >= boundary_margin)
        .cloned()
        .collect();
    if active.len() < 100 {
        let relax = r_base.max(0.5 * boundary_margin);
        active = voxels
            .iter()
            .filter(|(_, s)| *s >= relax)
            .cloned()
            .collect();
        if active.len() < 50 {
            active = voxels.clone();
        }
    }
    if active.is_empty() {
        return Err(CoreError::InvalidArgument("NACVT：活动体素为空".into()));
    }

    // 种子数与加权采样（p ∝ √sdf，Efraimidis-Spirakis）。
    let n_seed = (n_expected.max((v_cc / 50.0).floor()) as usize)
        .max(3)
        .clamp(3, n_max.max(3))
        .min(active.len());
    let mut rng = StdRng::seed_from_u64(p.seed);
    let mut keyed: Vec<(f64, usize)> = active
        .iter()
        .enumerate()
        .map(|(i, (_, s))| {
            let u: f64 = rng.gen_range(f64::EPSILON..1.0);
            (u.powf(1.0 / s.sqrt()), i)
        })
        .collect();
    keyed.select_nth_unstable_by(n_seed - 1, |a, b| {
        b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut spheres: Vec<Sphere> = keyed
        .into_iter()
        .take(n_seed)
        .map(|(_, i)| Sphere {
            x: active[i].0[0],
            y: active[i].0[1],
            z: active[i].0[2],
            r: r_base,
        })
        .collect();

    // 主循环（§6.4）。
    let alpha = 0.8_f64;
    let beta = 1.5_f64;
    let gamma = 0.5_f64;
    let d_char = (6.0 * v / std::f64::consts::PI).cbrt() * 10.0;
    let d_gap_tol = 0.5 * d_char;
    let mut e_prev = f64::INFINITY;
    // best-so-far：记录迭代中能量最低的状态，循环结束后回退，避免末轮加/删球劣化分布。
    let mut best_e = f64::INFINITY;
    let mut best_spheres = spheres.clone();
    for it in 0..p.iterations {
        crate::check_cancel(cancel)?;
        let ratio = sphere_volume_sum(&spheres) / v;
        let gpvdr = gpvdr_value(&spheres, p.sigma_p);
        let d_max = max_pair_dist(&spheres);
        let gap = (d_max - d_gap_tol).max(0.0) / 10.0;
        let e = alpha * (ratio - eta_l1).abs() + beta / gpvdr.max(1e-9) + gamma * gap;
        if e < best_e {
            best_e = e;
            best_spheres = spheres.clone();
        }
        // 收敛判据：能量平台期，或体积比达标且无间隙（早停，省迭代）。
        if it > 20
            && ((e - e_prev).abs() < 0.003
                || ((ratio - eta_l1).abs() <= 0.05 * eta_l1 && gap <= 1e-9))
        {
            break;
        }
        e_prev = e;
        if it > 0 && it % 5 == 0 {
            // 半径整体缩放。
            let scale = 1.0 + 0.1 * (eta_l1 - ratio);
            for s in &mut spheres {
                s.r = (s.r * scale).clamp(r_min, r_max);
            }
            // 加球：ratio 偏低或间隙过大，且未达 n_max。
            if (ratio < 0.9 * eta_l1 || d_max > d_gap_tol) && spheres.len() < n_max {
                if let Some(vx) = farthest_voxel(&voxels, &spheres) {
                    let new_r = r_base.min(r_min.max(vx.1 - p.penumbra_cushion));
                    if vx.1 >= new_r + 0.5 * p.penumbra_cushion {
                        spheres.push(Sphere {
                            x: vx.0[0],
                            y: vx.0[1],
                            z: vx.0[2],
                            r: new_r,
                        });
                    }
                }
            }
            // 删球：ratio 超上界且多于 n_min——删体积最大者（同体积取 sdf 最小），而非简单删末位。
            if ratio > 1.1 * eta_upper && spheres.len() > 3 {
                let idx = worst_removal_index(&spheres, &grid);
                spheres.remove(idx);
            }
        }
        // Lloyd 重定心。
        lloyd(&mut spheres, &active, &mut rng);
        // SDF 投影：不足则沿 SDF 梯度（内法向，退化时回退质心）推入，仍不足缩半径。
        let centroid = grid.centroid();
        for s in &mut spheres {
            let sd = grid.sdf_at([s.x, s.y, s.z]);
            let min_req = s.r + p.penumbra_cushion;
            if sd < min_req {
                let dir = push_dir(&grid, [s.x, s.y, s.z], centroid);
                let push = 1.2 * (min_req - sd);
                s.x += dir[0] * push;
                s.y += dir[1] * push;
                s.z += dir[2] * push;
                let sd2 = grid.sdf_at([s.x, s.y, s.z]);
                if sd2 < min_req {
                    // 上限 0.95·sdf：宁小勿越界；r_min 放不下时让位（闸门 1 r_floor 剔除兜底）。
                    s.r = r_min.max(sd2 * 0.90).min(sd2 * 0.95);
                }
            }
        }
    }
    // 末态劣于迭代中最优状态时回退（末轮加/删球可能临时抬高能量）。
    {
        let ratio = sphere_volume_sum(&spheres) / v;
        let gpvdr = gpvdr_value(&spheres, p.sigma_p);
        let d_max = max_pair_dist(&spheres);
        let gap = (d_max - d_gap_tol).max(0.0) / 10.0;
        let final_e = alpha * (ratio - eta_l1).abs() + beta / gpvdr.max(1e-9) + gamma * gap;
        if final_e > best_e {
            spheres = best_spheres;
        }
    }

    // L1 后处理（§6.5 四道闸门）。
    let spheres = l1_hard_sdf_gate(spheres, &grid, r_min, CONTAIN_MARGIN);
    let spheres = overlap_gate(spheres, work, overlap_threshold, cancel)?;
    let spheres = dmin_dedup(spheres, &grid, v, p.sigma_p);
    let spheres = compensate_growth(
        spheres, &grid, &voxels, v, eta_l1, eta_upper, r_min, r_max, r_base, p, n_max, cancel,
    )?;

    // L2 边缘球（§6.6）。
    let spheres = l2_fringe(
        spheres,
        &voxels,
        v,
        eta_mid,
        l2_r_max,
        CONTAIN_MARGIN,
        cancel,
    )?;

    // 原始 GTV SDF（闭运算触发时构建）：最终 containment 闸门 + 可观测指标共用。
    let grid_orig = if closed.is_some() {
        Some(SdfGrid::from_layers(layers))
    } else {
        None
    };
    // 最终 containment 闸门：闭运算后 work ⊋ layers（凹区填充不属于原始 GTV），
    // 对原始 layers 复验，越界球推送/收缩或剔除。
    let spheres = match &grid_orig {
        Some(g) => final_containment_gate(spheres, g, r_min, CONTAIN_MARGIN),
        None => spheres,
    };

    crate::check_cancel(cancel)?;
    let n = spheres.len();
    let volume_ratio = sphere_volume_sum(&spheres) / v;
    let mean_r = if n > 0 {
        spheres.iter().map(|s| s.r).sum::<f64>() / n as f64
    } else {
        0.0
    };
    let gpvdr = gpvdr_value(&spheres, p.sigma_p);
    let cqs = compute_cqs(&spheres, &grid, &voxels, v, p.sigma_p, d_char);
    // 可观测指标：相对原始 GTV 的最大越界量（无闭运算时以 work 网格为参照）。
    let metric_grid = grid_orig.as_ref().unwrap_or(&grid);
    let max_protrusion = spheres
        .iter()
        .map(|s| (s.r - metric_grid.sdf_at([s.x, s.y, s.z])).max(0.0))
        .fold(0.0_f64, f64::max);
    Ok(NacvtResult {
        spheres,
        cqs,
        volume_ratio,
        mean_r,
        gpvdr,
        max_protrusion,
    })
}

/// 闸门 1（§6.5.1）：硬 SDF 校验（含 containment 裕量）+ 最小体积门。
fn l1_hard_sdf_gate(spheres: Vec<Sphere>, grid: &SdfGrid, r_min: f64, margin: f64) -> Vec<Sphere> {
    let centroid = grid.centroid();
    let mut kept = Vec::new();
    for mut s in spheres {
        let sd = grid.sdf_at([s.x, s.y, s.z]);
        if sd >= s.r + margin {
            kept.push(s);
            continue;
        }
        // 收缩到 0.92·sdf − margin（≥ r_min 则保留）。
        let shrunk = 0.92 * sd - margin;
        if shrunk >= r_min {
            s.r = shrunk;
            kept.push(s);
            continue;
        }
        // 沿梯度方向向内平移 1.5·(r−sdf) 再验；仍失败剔除。
        let dir = push_dir(&grid, [s.x, s.y, s.z], centroid);
        let push = 1.5 * (s.r - sd);
        s.x += dir[0] * push;
        s.y += dir[1] * push;
        s.z += dir[2] * push;
        let sd2 = grid.sdf_at([s.x, s.y, s.z]);
        if sd2 >= s.r + margin {
            kept.push(s);
        }
    }
    // 最小体积门：V_sphere ≥ 0.9·V_sphere(r_min)。
    let r_floor = r_min * 0.9_f64.cbrt();
    kept.retain(|s| s.r >= r_floor);
    kept
}

/// 闸门 2（§6.5.2）：mask 圆盘近似 Shapely overlap——逐层 圆∩多边形/圆 面积占比平均。
fn overlap_gate(
    spheres: Vec<Sphere>,
    work: &RoiLayers,
    threshold: f64,
    cancel: &AtomicBool,
) -> Result<Vec<Sphere>, rtview_core::CoreError> {
    let (ox, oy, res, w, h) = work.grid();
    let masks: Vec<(f64, Vec<bool>)> = work
        .layer_masks()
        .map(|(k, m)| (k as f64 / 100.0, m.clone()))
        .collect();
    let kept: Vec<Sphere> = spheres
        .par_iter()
        .filter(|s| {
            let mut total = 0.0_f64;
            let mut count = 0_usize;
            for (z, mask) in &masks {
                let dz = z - s.z;
                if dz.abs() > s.r {
                    continue;
                }
                let r_slice = (s.r * s.r - dz * dz).max(0.0).sqrt();
                let (inside, cells) = disk_overlap(s.x, s.y, r_slice, mask, w, h, ox, oy, res);
                if cells == 0 {
                    continue;
                }
                total += inside as f64 / cells as f64;
                count += 1;
            }
            count > 0 && total / count as f64 >= threshold
        })
        .cloned()
        .collect();
    crate::check_cancel(cancel)?;
    Ok(kept)
}

/// 圆盘与 mask 的交集/总面积单元数。
fn disk_overlap(
    cx: f64,
    cy: f64,
    r: f64,
    mask: &[bool],
    w: usize,
    h: usize,
    ox: f64,
    oy: f64,
    res: f64,
) -> (usize, usize) {
    let gi = ((cx - ox) / res).round() as isize;
    let gj = ((cy - oy) / res).round() as isize;
    let gr = (r / res).ceil() as isize + 1;
    let limit = (r / res + 0.5).powi(2);
    let mut inside = 0_usize;
    let mut total = 0_usize;
    for di in -gr..=gr {
        let row = gj + di;
        if row < 0 || row >= h as isize {
            continue;
        }
        for dj in -gr..=gr {
            let col = gi + dj;
            if col < 0 || col >= w as isize {
                continue;
            }
            if (di as f64).powi(2) + (dj as f64).powi(2) <= limit {
                total += 1;
                if mask[(row as usize) * w + col as usize] {
                    inside += 1;
                }
            }
        }
    }
    (inside, total)
}

/// 闸门 3（§6.5.3）：成对 d_min 去重——循环找最近点对，违距删 sdf 较小者。
fn dmin_dedup(spheres: Vec<Sphere>, grid: &SdfGrid, v: f64, sigma_p: f64) -> Vec<Sphere> {
    let mut kept = spheres;
    let max_removals = (kept.len() / 4).max(2);
    let mut removed = 0;
    while removed < max_removals && kept.len() >= 2 {
        let n = kept.len();
        let char_len = 0.9 * (v / n as f64).cbrt();
        // 最近点对。
        let mut pair: Option<(usize, usize, f64)> = None;
        for i in 0..n {
            for j in (i + 1)..n {
                let d = sphere_dist(&kept[i], &kept[j]);
                if pair.map_or(true, |(_, _, bd)| d < bd) {
                    pair = Some((i, j, d));
                }
            }
        }
        let Some((i, j, d)) = pair else { break };
        let d_min = (kept[i].r + kept[j].r + sigma_p).min(char_len);
        if d >= d_min {
            break; // 最近点对未违距。
        }
        let sdi = grid.sdf_at([kept[i].x, kept[i].y, kept[i].z]);
        let sdj = grid.sdf_at([kept[j].x, kept[j].y, kept[j].z]);
        let drop = if sdi <= sdj { i } else { j };
        kept.remove(drop);
        removed += 1;
    }
    kept
}

/// 闸门 4（§6.5.4）：补偿生长/裁剪。
#[allow(clippy::too_many_arguments)]
fn compensate_growth(
    mut spheres: Vec<Sphere>,
    grid: &SdfGrid,
    voxels: &[([f64; 3], f64)],
    v: f64,
    eta_l1: f64,
    eta_upper: f64,
    r_min: f64,
    r_max: f64,
    r_base: f64,
    p: &NacvtParams,
    n_max: usize,
    cancel: &AtomicBool,
) -> Result<Vec<Sphere>, rtview_core::CoreError> {
    let mut ratio = sphere_volume_sum(&spheres) / v;
    // 生长：ratio < η_l1 − 0.01 → 最多 10 轮。
    let mut rounds = 0;
    while ratio < eta_l1 - 0.01 && rounds < 10 {
        rounds += 1;
        let mut grew = false;
        for s in &mut spheres {
            let sd = grid.sdf_at([s.x, s.y, s.z]);
            let avail = sd - s.r - p.penumbra_cushion;
            if avail > 0.5 {
                s.r = (s.r + (0.4 * avail).min(1.5)).min(r_max);
                grew = true;
            }
        }
        if !grew && spheres.len() < n_max {
            if let Some(vx) = farthest_voxel(voxels, &spheres) {
                let new_r = r_base.min(r_min.max(vx.1 - p.penumbra_cushion));
                if vx.1 >= new_r + 0.5 * p.penumbra_cushion {
                    spheres.push(Sphere {
                        x: vx.0[0],
                        y: vx.0[1],
                        z: vx.0[2],
                        r: new_r,
                    });
                }
            }
        }
        ratio = sphere_volume_sum(&spheres) / v;
    }
    // 裁剪：ratio > 1.1·η_upper → 最多 10 轮 r *= 0.95。
    let mut rounds2 = 0;
    while ratio > 1.1 * eta_upper && rounds2 < 10 {
        rounds2 += 1;
        for s in &mut spheres {
            s.r *= 0.95;
        }
        ratio = sphere_volume_sum(&spheres) / v;
    }
    crate::check_cancel(cancel)?;
    Ok(spheres)
}

/// L2 边缘球（§6.6）：预算内贪心加球（仅 SDF 校验，不做 overlap）。
fn l2_fringe(
    spheres: Vec<Sphere>,
    voxels: &[([f64; 3], f64)],
    v: f64,
    eta_mid: f64,
    l2_r_max: f64,
    margin: f64,
    cancel: &AtomicBool,
) -> Result<Vec<Sphere>, rtview_core::CoreError> {
    let l1_vtv = sphere_volume_sum(&spheres);
    let l2_budget = (eta_mid * v - l1_vtv).max(0.005 * v);
    let cands: Vec<([f64; 3], f64)> = voxels
        .iter()
        .filter(|(_, s)| *s >= L2_R_MIN)
        .cloned()
        .collect();
    if cands.is_empty() {
        return Ok(spheres);
    }
    // 步长抽稀至 ≤800。
    let stride = (cands.len() / L2_CAND_CAP).max(1);
    let thin: Vec<&([f64; 3], f64)> = cands.iter().step_by(stride).collect();
    let mut kept = spheres;
    let mut l2: Vec<Sphere> = Vec::new();
    let mut l2_vtv = 0.0;
    let mut fails = 0;
    for _ in 0..L2_GREEDY_MAX {
        crate::check_cancel(cancel)?;
        if fails >= L2_FAIL_LIMIT || l2_vtv >= l2_budget {
            break;
        }
        // 到所有已存球表面距离（d − r）最大的候选体素。
        let mut best: Option<(f64, [f64; 3], f64)> = None;
        for v in &thin {
            let mut min_surf = f64::INFINITY;
            for s in kept.iter().chain(l2.iter()) {
                let d = sphere_dist_to(s, v.0) - s.r;
                min_surf = min_surf.min(d);
            }
            if best.map_or(true, |(b, _, _)| min_surf > b) {
                best = Some((min_surf, v.0, v.1));
            }
        }
        let Some((_, pos, sdf)) = best else { break };
        let l2_r = (0.85 * sdf).clamp(L2_R_MIN, l2_r_max);
        // §6.6：对 L1 表面间隙 ≥ l2_r + 1mm；对 L2 表面间隙 ≥ 1mm；sdf ≥ l2_r + margin。
        let ok = sdf >= l2_r + margin
            && kept
                .iter()
                .all(|s| sphere_dist_to(s, pos) - s.r - l2_r >= l2_r + 1.0)
            && l2
                .iter()
                .all(|s| sphere_dist_to(s, pos) - s.r - l2_r >= 1.0);
        if ok {
            l2.push(Sphere {
                x: pos[0],
                y: pos[1],
                z: pos[2],
                r: l2_r,
            });
            l2_vtv += (4.0 / 3.0) * std::f64::consts::PI * l2_r.powi(3);
            fails = 0;
        } else {
            fails += 1;
        }
    }
    kept.extend(l2);
    Ok(kept)
}

/// 最终 containment 闸门：闭运算后 work ⊋ layers（凹区填充部分不属于原始 GTV），
/// 对原始 layers 的 SDF 复验每球；越界球先沿梯度向内推送以恢复覆盖，
/// 推送失败再收缩到 sdf−margin（≥ r_floor 保留，否则剔除）。
fn final_containment_gate(
    spheres: Vec<Sphere>,
    grid_orig: &SdfGrid,
    r_min: f64,
    margin: f64,
) -> Vec<Sphere> {
    let centroid = grid_orig.centroid();
    let r_floor = r_min * 0.9_f64.cbrt();
    let mut kept = Vec::new();
    for mut s in spheres {
        let mut sd = grid_orig.sdf_at([s.x, s.y, s.z]);
        // 向内推送（梯度方向，退化时回退质心）：仅当推送使 sdf 严格变差才停，
        // 平坦背景区（凹槽内 sdf 恒 0）允许继续推送以跨出凹区，至多 8 轮。
        for _ in 0..8 {
            if sd >= s.r + margin {
                break;
            }
            let dir = push_dir(&grid_orig, [s.x, s.y, s.z], centroid);
            let push = 1.2 * (s.r + margin - sd);
            let np = [
                s.x + dir[0] * push,
                s.y + dir[1] * push,
                s.z + dir[2] * push,
            ];
            let sd2 = grid_orig.sdf_at(np);
            if sd2 < sd {
                break; // 推送使 sdf 变差 → 停止，转收缩。
            }
            s.x = np[0];
            s.y = np[1];
            s.z = np[2];
            sd = sd2;
        }
        if sd >= s.r + margin {
            kept.push(s);
            continue;
        }
        // 推送失败 → 收缩到 sdf−margin（≥ r_floor 保留，否则剔除）。
        let shrunk = sd - margin;
        if shrunk >= r_floor {
            s.r = shrunk;
            kept.push(s);
        }
    }
    kept
}

/// CQS 复合质量评分（§6.7）：SRI/NGS/BCI/ISO/gPVDR/VVF 六项加权几何平均。
fn compute_cqs(
    spheres: &[Sphere],
    grid: &SdfGrid,
    voxels: &[([f64; 3], f64)],
    _v: f64,
    sigma_p: f64,
    d_char: f64,
) -> f64 {
    let n = spheres.len();
    if n == 0 || voxels.is_empty() {
        return 0.0;
    }
    // SRI：1 − std(min_dists)/mean(min_dists)。
    let sri = if n < 2 {
        1.0
    } else {
        let mut mins = vec![f64::INFINITY; n];
        for i in 0..n {
            for j in 0..n {
                if i != j {
                    mins[i] = mins[i].min(sphere_dist(&spheres[i], &spheres[j]));
                }
            }
        }
        let mean = mins.iter().sum::<f64>() / n as f64;
        if mean <= 0.0 {
            0.0
        } else {
            let var = mins.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / n as f64;
            (1.0 - var.sqrt() / mean).clamp(0.0, 1.0)
        }
    };
    // NGS：1 − d95/d_char（有效体素到最近质心距离 95 百分位）。
    let ngs = {
        let mut dists: Vec<f64> = voxels
            .par_iter()
            .map(|v| {
                let mut best = f64::INFINITY;
                for s in spheres {
                    best = best.min(sphere_dist_to(s, v.0));
                }
                best
            })
            .collect();
        dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((dists.len() as f64 * 0.95) as usize).min(dists.len() - 1);
        (1.0 - dists[idx] / d_char).clamp(0.0, 1.0)
    };
    // BCI：1 − Σ|sdf − r|/sdf / N。
    let bci = {
        let sum: f64 = spheres
            .iter()
            .map(|s| {
                let sd = grid.sdf_at([s.x, s.y, s.z]).max(1e-9);
                (sd - s.r).abs() / sd
            })
            .sum();
        (1.0 - sum / n as f64).clamp(0.0, 1.0)
    };
    // ISO：三向方差各向同性。
    let iso = {
        let mut cx = 0.0;
        let mut cy = 0.0;
        let mut cz = 0.0;
        for s in spheres {
            cx += s.x;
            cy += s.y;
            cz += s.z;
        }
        cx /= n as f64;
        cy /= n as f64;
        cz /= n as f64;
        let mut vx = 0.0;
        let mut vy = 0.0;
        let mut vz = 0.0;
        for s in spheres {
            vx += (s.x - cx).powi(2);
            vy += (s.y - cy).powi(2);
            vz += (s.z - cz).powi(2);
        }
        let (vx, vy, vz) = (vx / n as f64, vy / n as f64, vz / n as f64);
        let max_var = vx.max(vy).max(vz);
        let min_var = vx.min(vy).min(vz);
        if max_var <= 0.0 {
            1.0
        } else {
            (1.0 - (max_var - min_var) / max_var).clamp(0.0, 1.0)
        }
    };
    // gPVDR 归一。
    let gpvdr_n = if n < 2 {
        1.0
    } else {
        (gpvdr_value(spheres, sigma_p) / 1.5).clamp(0.0, 1.0)
    };
    // VVF：覆盖体素比例（d ≤ r + σ_p）。
    let vvf = {
        let covered = voxels
            .par_iter()
            .filter(|v| {
                spheres
                    .iter()
                    .any(|s| sphere_dist_to(s, v.0) <= s.r + sigma_p)
            })
            .count();
        let coverage = covered as f64 / voxels.len() as f64;
        ((1.0 - coverage) / 0.8).clamp(0.0, 1.0)
    };
    sri.powf(0.1)
        * ngs.powf(0.2)
        * bci.powf(0.2)
        * iso.powf(0.1)
        * gpvdr_n.powf(0.25)
        * vvf.powf(0.15)
}

/// Lloyd 重定心：活动体素分配最近质心 → 均值；空簇随机重投。
fn lloyd(spheres: &mut [Sphere], active: &[([f64; 3], f64)], rng: &mut StdRng) {
    if spheres.is_empty() || active.is_empty() {
        return;
    }
    let labels: Vec<usize> = active
        .par_iter()
        .map(|v| {
            let mut best = f64::INFINITY;
            let mut bi = 0_usize;
            for (i, s) in spheres.iter().enumerate() {
                let d = sphere_dist_to(s, v.0);
                if d < best {
                    best = d;
                    bi = i;
                }
            }
            bi
        })
        .collect();
    let mut sums = vec![[0.0_f64; 3]; spheres.len()];
    let mut counts = vec![0_u64; spheres.len()];
    for (li, v) in labels.iter().zip(active.iter()) {
        sums[*li][0] += v.0[0];
        sums[*li][1] += v.0[1];
        sums[*li][2] += v.0[2];
        counts[*li] += 1;
    }
    for i in 0..spheres.len() {
        if counts[i] > 0 {
            let n = counts[i] as f64;
            let t = [sums[i][0] / n, sums[i][1] / n, sums[i][2] / n];
            // 位移钳制：质心目标过远时按比例缩步长，防止球冲出 ROI 或分布振荡。
            let d = sphere_dist_to(&spheres[i], t);
            if d > LLOYD_MAX_STEP {
                let scale = LLOYD_MAX_STEP / d;
                spheres[i].x += (t[0] - spheres[i].x) * scale;
                spheres[i].y += (t[1] - spheres[i].y) * scale;
                spheres[i].z += (t[2] - spheres[i].z) * scale;
            } else {
                spheres[i].x = t[0];
                spheres[i].y = t[1];
                spheres[i].z = t[2];
            }
        } else {
            // 空簇随机重投：无目标点，不钳制。
            let v = active[rng.gen_range(0..active.len())];
            spheres[i].x = v.0[0];
            spheres[i].y = v.0[1];
            spheres[i].z = v.0[2];
        }
    }
}

/// 全部有效体素中离质心集合最远者（min 距离最大）。
fn farthest_voxel(voxels: &[([f64; 3], f64)], spheres: &[Sphere]) -> Option<([f64; 3], f64)> {
    if spheres.is_empty() {
        return voxels.first().cloned();
    }
    voxels
        .par_iter()
        .map(|v| {
            let mut min_d = f64::INFINITY;
            for s in spheres {
                min_d = min_d.min(sphere_dist_to(s, v.0));
            }
            (min_d, *v)
        })
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, v)| v)
}

fn sphere_volume_sum(spheres: &[Sphere]) -> f64 {
    spheres
        .iter()
        .map(|s| (4.0 / 3.0) * std::f64::consts::PI * s.r.powi(3))
        .sum()
}

/// gPVDR = mean_{i<j} d_ij / (r_i + r_j + 2σ_p)（n<2 → 1.0 中性）。
fn gpvdr_value(spheres: &[Sphere], sigma_p: f64) -> f64 {
    let n = spheres.len();
    if n < 2 {
        return 1.0;
    }
    let mut sum = 0.0;
    let mut count = 0_u64;
    for i in 0..n {
        for j in (i + 1)..n {
            let d = sphere_dist(&spheres[i], &spheres[j]);
            sum += d / (spheres[i].r + spheres[j].r + 2.0 * sigma_p);
            count += 1;
        }
    }
    if count == 0 {
        1.0
    } else {
        sum / count as f64
    }
}

fn max_pair_dist(spheres: &[Sphere]) -> f64 {
    let mut m: f64 = 0.0;
    for i in 0..spheres.len() {
        for j in (i + 1)..spheres.len() {
            m = m.max(sphere_dist(&spheres[i], &spheres[j]));
        }
    }
    m
}

fn sphere_dist(a: &Sphere, b: &Sphere) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let dz = a.z - b.z;
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn sphere_dist_to(s: &Sphere, p: [f64; 3]) -> f64 {
    let dx = s.x - p[0];
    let dy = s.y - p[1];
    let dz = s.z - p[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// from → to 单位方向向量。
fn dir_to(from: [f64; 3], to: [f64; 3]) -> [f64; 3] {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0].powi(2) + d[1].powi(2) + d[2].powi(2)).sqrt();
    if len < 1e-9 {
        [0.0; 3]
    } else {
        [d[0] / len, d[1] / len, d[2] / len]
    }
}

/// 推送方向：SDF 梯度（内法向，远离最近背景）；梯度退化（|∇|≈0，如深背景区）时回退质心方向。
fn push_dir(grid: &SdfGrid, p: [f64; 3], centroid: [f64; 3]) -> [f64; 3] {
    const H: f64 = 1.0;
    let gx = grid.sdf_at([p[0] + H, p[1], p[2]]) - grid.sdf_at([p[0] - H, p[1], p[2]]);
    let gy = grid.sdf_at([p[0], p[1] + H, p[2]]) - grid.sdf_at([p[0], p[1] - H, p[2]]);
    let gz = grid.sdf_at([p[0], p[1], p[2] + H]) - grid.sdf_at([p[0], p[1], p[2] - H]);
    let len = (gx * gx + gy * gy + gz * gz).sqrt();
    if len > 1e-6 {
        [gx / len, gy / len, gz / len]
    } else {
        dir_to(p, centroid)
    }
}

/// 体积超界时待删球索引：体积（r³）最大者，同体积取 sdf 最小（放置差）者。
fn worst_removal_index(spheres: &[Sphere], grid: &SdfGrid) -> usize {
    let max_vol = spheres.iter().map(|s| s.r.powi(3)).fold(f64::MIN, f64::max);
    let mut best = 0;
    let mut best_sdf = f64::INFINITY;
    for (i, s) in spheres.iter().enumerate() {
        if s.r.powi(3) >= max_vol - 1e-9 {
            let sd = grid.sdf_at([s.x, s.y, s.z]);
            if sd < best_sdf {
                best_sdf = sd;
                best = i;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 60×60×40mm 近似椭球 ROI（约 50cc，Medium 类触发闭运算）。
    fn ellipsoid_layers() -> RoiLayers {
        let mut contours = Vec::new();
        for zi in 0..=20 {
            let z = zi as f64 * 2.0;
            let t = (zi as f64 / 20.0 - 0.5) * 2.0;
            let rx = 30.0 * (1.0 - t * t).max(0.05).sqrt();
            let ry = 25.0 * (1.0 - t * t).max(0.05).sqrt();
            let pts: Vec<[f64; 3]> = (0..24)
                .map(|i| {
                    let a = i as f64 / 24.0 * 2.0 * std::f64::consts::PI;
                    [30.0 + rx * a.cos(), 30.0 + ry * a.sin(), z]
                })
                .collect();
            contours.push(pts);
        }
        RoiLayers::from_contours(&contours)
    }

    /// U 形凹 ROI：120×100×H mm，顶部开槽 40×50。
    /// H=30（2mm 层）→ 300cc（Medium，触发闭运算）；H=24（8mm 层）→ 240cc。
    fn u_shape_layers(z_step: f64) -> RoiLayers {
        let mut contours = Vec::new();
        let mut z = 0.0;
        while z <= 30.0 + 1e-9 {
            let pts = vec![
                [0.0, 0.0, z],
                [120.0, 0.0, z],
                [120.0, 100.0, z],
                [80.0, 100.0, z],
                [80.0, 50.0, z],
                [40.0, 50.0, z],
                [40.0, 100.0, z],
                [0.0, 100.0, z],
            ];
            contours.push(pts);
            z += z_step;
        }
        RoiLayers::from_contours(&contours)
    }

    #[test]
    fn deterministic_with_same_seed() {
        let layers = ellipsoid_layers();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let p = NacvtParams {
            iterations: 30,
            ..Default::default()
        };
        let a = generate(&layers, &p, &cancel).unwrap();
        let b = generate(&layers, &p, &cancel).unwrap();
        assert_eq!(a.spheres.len(), b.spheres.len());
        for (x, y) in a.spheres.iter().zip(&b.spheres) {
            assert!((x.x - y.x).abs() < 1e-9 && (x.r - y.r).abs() < 1e-9);
        }
    }

    #[test]
    fn spheres_inside_roi_and_ratio_bounded() {
        let layers = ellipsoid_layers();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let p = NacvtParams {
            iterations: 30,
            ..Default::default()
        };
        let out = generate(&layers, &p, &cancel).unwrap();
        assert!(!out.spheres.is_empty());
        let grid_orig = SdfGrid::from_layers(&layers);
        // 球心落在 ROI 内（闸门后），且整球收于原始 GTV。
        for s in &out.spheres {
            assert!(
                layers.contains_point([s.x, s.y, s.z]),
                "sphere outside ROI: {:?} r={}",
                [s.x, s.y, s.z],
                s.r
            );
            let sd = grid_orig.sdf_at([s.x, s.y, s.z]);
            assert!(
                sd >= s.r,
                "sphere exceeds original GTV: center sdf {sd} < r {}",
                s.r
            );
            assert!(s.r >= 1.0 && s.r <= 12.0, "radius {} out of range", s.r);
        }
        // 体积比有界（补偿生长/裁剪后 ≤ 0.3）。
        assert!(out.volume_ratio <= 0.3, "ratio {}", out.volume_ratio);
        assert!(out.cqs >= 0.0 && out.cqs <= 1.0);
        // containment 不变量哨兵：闸门后最大越界量应为 0。
        assert!(
            out.max_protrusion <= 1e-9,
            "max_protrusion {} > 0",
            out.max_protrusion
        );
    }

    #[test]
    fn target_ratio_override_changes_result() {
        let layers = ellipsoid_layers();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let base = generate(
            &layers,
            &NacvtParams {
                iterations: 20,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        let high = generate(
            &layers,
            &NacvtParams {
                target_ratio: Some(0.08),
                iterations: 20,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        // 更高目标比 → 更大体积比（或球数/半径增加）。
        assert!(
            high.volume_ratio > base.volume_ratio || high.spheres.len() > base.spheres.len(),
            "base {:?} high {:?}",
            base.volume_ratio,
            high.volume_ratio
        );
    }

    #[test]
    fn tiny_roi_returns_error_or_few_spheres() {
        // 4×3×3mm 演示级 ROI：半影约束下无法放球 → 错误或极少球（不应 panic）。
        let contours = vec![
            vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 3.0, 0.0],
                [0.0, 3.0, 0.0],
            ],
            vec![
                [0.0, 0.0, 3.0],
                [4.0, 0.0, 3.0],
                [4.0, 3.0, 3.0],
                [0.0, 3.0, 3.0],
            ],
        ];
        let layers = RoiLayers::from_contours(&contours);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let p = NacvtParams {
            iterations: 20,
            ..Default::default()
        };
        match generate(&layers, &p, &cancel) {
            Ok(out) => assert!(out.spheres.len() <= 3),
            Err(_) => {}
        }
    }

    #[test]
    fn concave_gtv_contained_in_original() {
        // U 形凹 GTV（300cc → Medium 触发闭运算）：最终 containment 闸门后，
        // 所有球必须收于原始 GTV（而非闭运算 work 区域），seed 扫描验证稳健性。
        let layers = u_shape_layers(2.0);
        let grid_orig = SdfGrid::from_layers(&layers);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        for seed in 0..5 {
            let p = NacvtParams {
                iterations: 30,
                seed,
                ..Default::default()
            };
            let out = generate(&layers, &p, &cancel).unwrap();
            assert!(!out.spheres.is_empty(), "seed {seed}: 未生成球");
            for s in &out.spheres {
                let sd = grid_orig.sdf_at([s.x, s.y, s.z]);
                assert!(
                    sd >= s.r,
                    "seed {seed}: sphere exceeds original GTV: center sdf {sd} < r {}",
                    s.r
                );
            }
            assert!(
                out.max_protrusion <= 1e-9,
                "seed {seed}: max_protrusion {} > 0",
                out.max_protrusion
            );
        }
    }

    #[test]
    fn sparse_z_centers_within_contour_range() {
        // 8mm 层距：z 填充钳制在 [minz, maxz]，球心不得超出轮廓 z 范围。
        let layers = u_shape_layers(8.0);
        let [_, _, _, _, minz, maxz] = layers.bounds();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let p = NacvtParams {
            iterations: 30,
            ..Default::default()
        };
        let out = generate(&layers, &p, &cancel).unwrap();
        assert!(!out.spheres.is_empty());
        for s in &out.spheres {
            assert!(
                s.z >= minz - 0.5 && s.z <= maxz + 0.5,
                "sphere z {} outside contour range [{minz}, {maxz}]",
                s.z
            );
        }
    }
}
